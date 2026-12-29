// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native guider M7 routes (T76): Guiding Coach (`/guider/coach*`), incident flight recorder
//! (`/guider/incidents*`), learning algorithm state (`/guider/algorithms`) and the periodic-error
//! store (`/guider/periodic-error`).

use std::io::Write;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_app::guider::AdvancedGuiderError;
use ferrosky_proto::{
    CoachActionsRequest, CoachFindingDto, CoachHistoryQuery, CoachReportDto, CoachStartRequest,
    CoachStartResultDto, CoachStatusDto, GuideAlgorithmsDto, GuideIncidentDto,
    GuideIncidentImageDto, GuideIncidentImageKind, GuideIncidentKeptRequest, GuideIncidentListDto,
    GuideIncidentMarkRequest, GuideIncidentMarkedDto, GuideIncidentsDeletedDto, Problem,
    ProblemCode, Scope,
};
use tokio::sync::mpsc;

use crate::extract::{Json, Path, Query};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::routes::images::{BinaryBody, channel_body, disposition};
use crate::server::RouteTable;

/// Coach step names accepted in `steps`.
const COACH_STEPS: [&str; 4] = ["CameraCheck", "Drift", "MountResponse", "Trials"];
/// Longest note of a manual incident mark.
const MAX_NOTE_CHARS: usize = 500;
/// Bytes per archive chunk sent to the client.
const ARCHIVE_CHUNK: usize = 64 * 1024;

/// Register the coach, incident and algorithm routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = RouteTable::new();
    let table = route!(table, GET "/guider/coach" => get_coach, Scope::Read);
    let table = route!(table, POST "/guider/coach" => start_coach, Scope::Control);
    let table = route!(table, POST "/guider/coach/skip" => skip_coach, Scope::Control);
    let table = route!(table, POST "/guider/coach/cancel" => cancel_coach, Scope::Control);
    let table = route!(table, POST "/guider/coach/actions" => apply_coach_actions, Scope::Control);
    let table = route!(table, GET "/guider/coach/history" => get_coach_history, Scope::Read);
    let table = route!(table, GET "/guider/coach/hints" => get_coach_hints, Scope::Read);
    let table =
        route!(table, DELETE "/guider/coach/hints/{id}" => dismiss_coach_hint, Scope::Control);
    let table = route!(table, GET "/guider/incidents" => get_incidents, Scope::Read);
    let table = route!(table, DELETE "/guider/incidents" => delete_incidents, Scope::Control);
    let table = route!(table, POST "/guider/incidents/mark" => mark_incident, Scope::Control);
    let table = route!(table, GET "/guider/incidents/{id}" => get_incident, Scope::Read);
    let table = route!(table, DELETE "/guider/incidents/{id}" => delete_incident, Scope::Control);
    let table =
        route!(table, PUT "/guider/incidents/{id}/kept" => set_incident_kept, Scope::Control);
    let table =
        route!(table, GET "/guider/incidents/{id}/archive" => get_incident_archive, Scope::Read);
    let table = route!(table,
        GET "/guider/incidents/{id}/frames/{frame}/images/{kind}" => get_incident_image,
        Scope::Read);
    let table = route!(table,
        GET "/guider/incidents/{id}/frames/{frame}/crops" => get_incident_crops, Scope::Read);
    let table = route!(table, GET "/guider/algorithms" => get_algorithms, Scope::Read);
    route!(table, DELETE "/guider/periodic-error" => forget_periodic_error, Scope::Control)
}

/// OpenAPI operations of the coach, incident and algorithm routes.
#[derive(utoipa::OpenApi)]
#[openapi(paths(
    get_coach,
    start_coach,
    skip_coach,
    cancel_coach,
    apply_coach_actions,
    get_coach_history,
    get_coach_hints,
    dismiss_coach_hint,
    get_incidents,
    delete_incidents,
    mark_incident,
    get_incident,
    delete_incident,
    set_incident_kept,
    get_incident_archive,
    get_incident_image,
    get_incident_crops,
    get_algorithms,
    forget_periodic_error
))]
pub struct Doc;

impl From<AdvancedGuiderError> for ApiProblem {
    fn from(error: AdvancedGuiderError) -> Self {
        match error {
            AdvancedGuiderError::Guider(error) => error.into(),
            AdvancedGuiderError::NotFound(message) => {
                Self::new(ProblemCode::NotFound, message).with_reason("guider-entry-not-found", &[])
            }
            AdvancedGuiderError::Invalid(message) => {
                Self::new(ProblemCode::InvalidState, message.clone())
                    .with_reason("guider-invalid-state", &[("detail", message)])
            }
            AdvancedGuiderError::CoachRejected {
                code,
                message,
                parameters,
            } => {
                let problem = if code == "coach.busy" {
                    ProblemCode::ResourceBusy
                } else {
                    ProblemCode::InvalidState
                };
                let value = |name: &str| {
                    parameters
                        .get(name)
                        .map_or_else(String::new, ToString::to_string)
                };
                let refused = Self::new(problem, message.clone());
                let refused = match code.as_str() {
                    "coach.busy" => refused.with_reason("coach-busy", &[]),
                    "coach.nearPole" => refused.with_reason(
                        "coach-near-pole",
                        &[
                            ("declination", value("declinationDeg")),
                            ("max", value("maxDeclinationDeg")),
                        ],
                    ),
                    _ => refused.with_reason("coach-not-started", &[("detail", message)]),
                };
                refused
                    .with("messageCode", code)
                    .with("messageParameters", parameters)
            }
            AdvancedGuiderError::Internal(message) => Self::new(ProblemCode::Internal, message),
        }
    }
}

fn validate_coach_request(request: &CoachStartRequest) -> ApiResult<()> {
    for (i, step) in request.steps.iter().flatten().enumerate() {
        if !COACH_STEPS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(step))
        {
            return Err(ApiProblem::validation_one(
                &format!("/steps/{i}"),
                format!("must be one of {}", COACH_STEPS.join(", ")),
            ));
        }
    }
    for (i, exposure) in request.exposure_seconds.iter().flatten().enumerate() {
        if !exposure.is_finite() || !(0.01..=30.0).contains(exposure) {
            return Err(ApiProblem::validation_one(
                &format!("/exposureSeconds/{i}"),
                "must be in 0.01..=30",
            ));
        }
    }
    for (pointer, list) in [
        (
            "/exposureSeconds",
            request.exposure_seconds.as_ref().map(Vec::len),
        ),
        ("/gains", request.gains.as_ref().map(Vec::len)),
    ] {
        if list.is_some_and(|len| len > 12) {
            return Err(ApiProblem::validation_one(pointer, "at most 12 entries"));
        }
    }
    if request
        .frames_per_combination
        .is_some_and(|frames| !(3..=50).contains(&frames))
    {
        return Err(ApiProblem::validation_one(
            "/framesPerCombination",
            "must be in 3..=50",
        ));
    }
    for (pointer, value, min, max) in [
        ("/driftSeconds", request.drift_seconds, 120.0, 1800.0),
        ("/trialSeconds", request.trial_seconds, 30.0, 600.0),
    ] {
        if value.is_some_and(|v| !v.is_finite() || !(min..=max).contains(&v)) {
            return Err(ApiProblem::validation_one(
                pointer,
                format!("must be in {min}..={max}"),
            ));
        }
    }
    Ok(())
}

/// Status and findings of the guiding assistant (coach) that analyzes guiding quality.
#[utoipa::path(get, path = "/guider/coach", operation_id = "getGuidingCoach", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Status of the running or last coach session", body = CoachStatusDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Guider not configured", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_coach(State(core): State<CoreHandle>) -> ApiResult<Json<CoachStatusDto>> {
    Ok(Json(core.guider().coach_status()?))
}

/// Start the guiding assistant to measure drift and mount response and suggest better settings.
#[utoipa::path(post, path = "/guider/coach", operation_id = "startGuidingCoach", tag = "guider",
    security(("bearer" = ["control"])),
    request_body = CoachStartRequest,
    responses(
        (status = 200, description = "The session started; follow it with `GET /guider/coach` or topic `guider.coach`", body = CoachStartResultDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected, busy (`messageCode` coach.busy) or near the pole (coach.nearPole)", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Not the native guider", body = Problem, content_type = "application/problem+json")
    )
)]
async fn start_coach(
    State(core): State<CoreHandle>,
    Json(request): Json<CoachStartRequest>,
) -> ApiResult<Json<CoachStartResultDto>> {
    validate_coach_request(&request)?;
    Ok(Json(core.guider().start_coach(request)?))
}

/// Skip the current step of the guiding assistant.
#[utoipa::path(post, path = "/guider/coach/skip", operation_id = "skipGuidingCoachStep", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Status after skipping the running step", body = CoachStatusDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected, or no session runs", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Not the native guider", body = Problem, content_type = "application/problem+json")
    )
)]
async fn skip_coach(State(core): State<CoreHandle>) -> ApiResult<Json<CoachStatusDto>> {
    Ok(Json(core.guider().skip_coach_step()?))
}

/// Cancel the guiding assistant and restore the temporary settings.
#[utoipa::path(post, path = "/guider/coach/cancel", operation_id = "cancelGuidingCoach", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Status after cancelling; temporary settings are restored", body = CoachStatusDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected, or no session runs", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Not the native guider", body = Problem, content_type = "application/problem+json")
    )
)]
async fn cancel_coach(State(core): State<CoreHandle>) -> ApiResult<Json<CoachStatusDto>> {
    Ok(Json(core.guider().cancel_coach()?))
}

/// Apply guiding setting changes recommended by the guiding assistant.
#[utoipa::path(post, path = "/guider/coach/actions", operation_id = "applyGuidingCoachActions", tag = "guider",
    security(("bearer" = ["control"])),
    request_body = CoachActionsRequest,
    responses(
        (status = 204, description = "The setting changes were applied and saved in the guider settings"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown finding, hint or trial", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Nothing to apply, or a setting was refused", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Not the native guider", body = Problem, content_type = "application/problem+json")
    )
)]
async fn apply_coach_actions(
    State(core): State<CoreHandle>,
    Json(request): Json<CoachActionsRequest>,
) -> ApiResult<StatusCode> {
    if request.ids.is_empty() {
        return Err(ApiProblem::validation_one("/ids", "must not be empty"));
    }
    match core.guider().apply_coach_actions(&request.ids).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(AdvancedGuiderError::Invalid(message)) => {
            Err(ApiProblem::validation_one("/ids", message))
        }
        Err(error) => Err(error.into()),
    }
}

/// Earlier guiding assistant runs and their results.
#[utoipa::path(get, path = "/guider/coach/history", operation_id = "getGuidingCoachHistory", tag = "guider",
    security(("bearer" = ["read"])),
    params(CoachHistoryQuery),
    responses(
        (status = 200, description = "Stored coach reports of the active profile, newest first", body = [CoachReportDto]),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Guider not configured", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_coach_history(
    State(core): State<CoreHandle>,
    Query(query): Query<CoachHistoryQuery>,
) -> ApiResult<Json<Vec<CoachReportDto>>> {
    let max = query.effective_max() as usize;
    Ok(Json(core.guider().coach_history(max).await?))
}

/// Current hints for improving guiding.
#[utoipa::path(get, path = "/guider/coach/hints", operation_id = "getGuidingCoachHints", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Active live coaching hints", body = [CoachFindingDto]),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Not the native guider", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_coach_hints(State(core): State<CoreHandle>) -> ApiResult<Json<Vec<CoachFindingDto>>> {
    Ok(Json(core.guider().coach_hints()?))
}

/// Dismiss one guiding hint.
#[utoipa::path(delete, path = "/guider/coach/hints/{id}", operation_id = "dismissGuidingCoachHint", tag = "guider",
    security(("bearer" = ["control"])),
    params(("id" = String, Path, description = "Hint id")),
    responses(
        (status = 204, description = "Hidden for the rest of the guiding session (a one-time hint for good)"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown hint", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Not the native guider", body = Problem, content_type = "application/problem+json")
    )
)]
async fn dismiss_coach_hint(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    core.guider().dismiss_hint(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// List recorded guiding incidents such as lost stars or large errors.
#[utoipa::path(get, path = "/guider/incidents", operation_id = "getGuideIncidents", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Incidents (newest first) and the recorder's storage budget", body = GuideIncidentListDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Guider not configured", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_incidents(State(core): State<CoreHandle>) -> ApiResult<Json<GuideIncidentListDto>> {
    Ok(Json(core.guider().incidents().await?))
}

/// Delete all recorded guiding incidents that are not marked to keep.
#[utoipa::path(delete, path = "/guider/incidents", operation_id = "deleteGuideIncidents", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Every incident that is not kept was deleted", body = GuideIncidentsDeletedDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Guider not configured", body = Problem, content_type = "application/problem+json")
    )
)]
async fn delete_incidents(
    State(core): State<CoreHandle>,
) -> ApiResult<Json<GuideIncidentsDeletedDto>> {
    let deleted = core.guider().delete_all_incidents().await?;
    Ok(Json(GuideIncidentsDeletedDto {
        deleted: u32::try_from(deleted).unwrap_or(u32::MAX),
    }))
}

/// Record the last minutes of guiding as an incident for later analysis.
#[utoipa::path(post, path = "/guider/incidents/mark", operation_id = "markGuideIncident", tag = "guider",
    security(("bearer" = ["control"])),
    request_body = GuideIncidentMarkRequest,
    responses(
        (status = 200, description = "The last 2 minutes and the next 30 s are recorded as a manual incident (or the incident being recorded got the mark)", body = GuideIncidentMarkedDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected, recorder off, or neither guiding nor calibrating", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Not the native guider", body = Problem, content_type = "application/problem+json")
    )
)]
async fn mark_incident(
    State(core): State<CoreHandle>,
    Json(request): Json<GuideIncidentMarkRequest>,
) -> ApiResult<Json<GuideIncidentMarkedDto>> {
    if request
        .note
        .as_ref()
        .is_some_and(|note| note.chars().count() > MAX_NOTE_CHARS)
    {
        return Err(ApiProblem::validation_one(
            "/note",
            format!("at most {MAX_NOTE_CHARS} characters"),
        ));
    }
    let id = core.guider().mark_incident(request.note.as_deref()).await?;
    Ok(Json(GuideIncidentMarkedDto { id }))
}

/// Details and diagnosis of one guiding incident.
#[utoipa::path(get, path = "/guider/incidents/{id}", operation_id = "getGuideIncident", tag = "guider",
    security(("bearer" = ["read"])),
    params(("id" = String, Path, description = "Incident id")),
    responses(
        (status = 200, description = "The incident with triggers, timeline, diagnosis and per-frame telemetry", body = GuideIncidentDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown incident", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_incident(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<Json<GuideIncidentDto>> {
    Ok(Json(core.guider().incident(&id).await?))
}

/// Delete one guiding incident.
#[utoipa::path(delete, path = "/guider/incidents/{id}", operation_id = "deleteGuideIncident", tag = "guider",
    security(("bearer" = ["control"])),
    params(("id" = String, Path, description = "Incident id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown incident", body = Problem, content_type = "application/problem+json")
    )
)]
async fn delete_incident(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    core.guider().delete_incident(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Keep a guiding incident from being deleted, or release it.
#[utoipa::path(put, path = "/guider/incidents/{id}/kept", operation_id = "setGuideIncidentKept", tag = "guider",
    security(("bearer" = ["control"])),
    params(("id" = String, Path, description = "Incident id")),
    request_body = GuideIncidentKeptRequest,
    responses(
        (status = 204, description = "Kept out of the budget rotation, or released"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown incident", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_incident_kept(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
    Json(request): Json<GuideIncidentKeptRequest>,
) -> ApiResult<StatusCode> {
    core.guider().set_incident_kept(&id, request.kept).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `io::Write` into the bounded body channel (blocking; the archive is written on a blocking
/// thread). Sends the rest on drop.
struct ArchiveWriter {
    tx: mpsc::Sender<std::io::Result<Bytes>>,
    buf: Vec<u8>,
}

impl ArchiveWriter {
    fn send_buf(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(ARCHIVE_CHUNK));
        self.tx
            .blocking_send(Ok(Bytes::from(chunk)))
            .map_err(|_| std::io::ErrorKind::BrokenPipe.into())
    }
}

impl Write for ArchiveWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let n = data.len().min(ARCHIVE_CHUNK - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        if self.buf.len() == ARCHIVE_CHUNK {
            self.send_buf()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.send_buf()
    }
}

impl Drop for ArchiveWriter {
    fn drop(&mut self) {
        let _ = self.send_buf();
    }
}

/// Download one guiding incident with its data as a zip file.
#[utoipa::path(get, path = "/guider/incidents/{id}/archive", operation_id = "getGuideIncidentArchive", tag = "guider",
    security(("bearer" = ["read"])),
    params(("id" = String, Path, description = "Incident id")),
    responses(
        (status = 200, description = "Zip archive (`incident.json`, FITS images, `settings.json`, `guide-log.txt`, `app-log.txt`, `README.txt`), streamed", body = BinaryBody, content_type = "application/zip"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown incident", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_incident_archive(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let guider = core.guider().clone();
    if !guider.incident_exists(&id).await? {
        return Err(
            ApiProblem::new(ProblemCode::NotFound, format!("incident {id} not found"))
                .with_reason("incident-not-found", &[("id", id.clone())]),
        );
    }
    let (tx, rx) = mpsc::channel(2);
    let writer = ArchiveWriter {
        tx: tx.clone(),
        buf: Vec::with_capacity(ARCHIVE_CHUNK),
    };
    let name = format!("incident-{id}.zip");
    tokio::spawn(async move {
        if let Err(error) = guider.write_incident_archive(&id, Box::new(writer)).await {
            tracing::warn!(%error, "incident archive download failed");
            // ends the body with an error instead of a truncated zip
            let _ = tx.send(Err(std::io::Error::other(error.to_string()))).await;
        }
    });
    let mut response = Response::new(channel_body(rx));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(header::CONTENT_DISPOSITION, disposition(&name));
    Ok(response)
}

/// 16-bit grayscale PNG of an incident image.
fn png16(image: &GuideIncidentImageDto) -> Result<Vec<u8>, String> {
    let width = u32::try_from(image.width).map_err(|e| e.to_string())?;
    let height = u32::try_from(image.height).map_err(|e| e.to_string())?;
    if image.pixels.len() != width as usize * height as usize {
        return Err("incident image size does not match its pixels".into());
    }
    let mut data = Vec::with_capacity(image.pixels.len() * 2);
    for pixel in &image.pixels {
        data.extend_from_slice(&pixel.to_be_bytes());
    }
    let mut out = Vec::with_capacity(data.len() / 2 + 256);
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&data).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// Guide camera image of one frame of a guiding incident.
#[utoipa::path(get, path = "/guider/incidents/{id}/frames/{frame}/images/{kind}", operation_id = "getGuideIncidentImage", tag = "guider",
    security(("bearer" = ["read"])),
    params(
        ("id" = String, Path, description = "Incident id"),
        ("frame" = i64, Path, description = "Frame number"),
        ("kind" = GuideIncidentImageKind, Path, description = "`context` (binned full frame) or `key` (unbinned region around the guide star)")
    ),
    responses(
        (status = 200, description = "16-bit grayscale PNG with the image geometry in headers", body = BinaryBody, content_type = "image/png",
            headers(
                ("X-Width" = i32, description = "Width in the image's own pixels"),
                ("X-Height" = i32, description = "Height in the image's own pixels"),
                ("X-Binning" = i32, description = "Sensor pixels per image pixel along each axis"),
                ("X-X0" = i32, description = "Left edge, sensor pixels"),
                ("X-Y0" = i32, description = "Top edge, sensor pixels"),
                ("X-Bit-Depth" = i32, description = "Significant bits per sample")
            )),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown incident, image kind, or no such image of the frame", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_incident_image(
    State(core): State<CoreHandle>,
    Path((id, frame, kind)): Path<(String, i64, String)>,
) -> ApiResult<Response> {
    let kind = match kind.as_str() {
        "context" => GuideIncidentImageKind::Context,
        "key" => GuideIncidentImageKind::Key,
        _ => {
            return Err(ApiProblem::new(
                ProblemCode::NotFound,
                format!("unknown incident image kind {kind}; use context or key"),
            )
            .with_reason("incident-image-kind-unknown", &[("kind", kind.clone())]));
        }
    };
    let image = core.guider().incident_image(&id, frame, kind).await?;
    let (image, png) = tokio::task::spawn_blocking(move || {
        let png = png16(&image);
        (image, png)
    })
    .await
    .map_err(|error| ApiProblem::new(ProblemCode::Internal, error.to_string()))?;
    let png = png.map_err(|error| ApiProblem::new(ProblemCode::Internal, error))?;
    let len = png.len();
    let mut response = Response::new(Body::from(png));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    for (name, value) in [
        ("x-width", image.width),
        ("x-height", image.height),
        ("x-binning", image.binning),
        ("x-x0", image.x0),
        ("x-y0", image.y0),
        ("x-bit-depth", image.bit_depth),
    ] {
        headers.insert(HeaderName::from_static(name), HeaderValue::from(value));
    }
    Ok(response)
}

/// Star cutouts of one frame of a guiding incident.
#[utoipa::path(get, path = "/guider/incidents/{id}/frames/{frame}/crops", operation_id = "getGuideIncidentCrops", tag = "guider",
    security(("bearer" = ["read"])),
    params(
        ("id" = String, Path, description = "Incident id"),
        ("frame" = i64, Path, description = "Frame number")
    ),
    responses(
        (status = 200, description = "Star crops of the frame with their 16-bit pixels (empty when none were kept)", body = [GuideIncidentImageDto]),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown incident", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_incident_crops(
    State(core): State<CoreHandle>,
    Path((id, frame)): Path<(String, i64)>,
) -> ApiResult<Json<Vec<GuideIncidentImageDto>>> {
    Ok(Json(core.guider().incident_crops(&id, frame).await?))
}

/// Available guiding algorithms and their current state.
#[utoipa::path(get, path = "/guider/algorithms", operation_id = "getGuideAlgorithms", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "What the learning guide algorithms, the Dec drift mode and the Dec play model know", body = GuideAlgorithmsDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Not the native guider", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_algorithms(State(core): State<CoreHandle>) -> ApiResult<Json<GuideAlgorithmsDto>> {
    Ok(Json(core.guider().algorithms()?))
}

/// Forget the learned periodic error of the mount.
#[utoipa::path(delete, path = "/guider/periodic-error", operation_id = "forgetPeriodicError", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "The periodic error learned for the connected mount is forgotten (engine and store)"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Not the native guider", body = Problem, content_type = "application/problem+json")
    )
)]
async fn forget_periodic_error(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    core.guider().forget_periodic_error().await?;
    Ok(StatusCode::NO_CONTENT)
}
