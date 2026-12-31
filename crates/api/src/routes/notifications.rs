// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Notifications and session reports (`/notifications/*`, API.md section 17).

use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ferrosky_app::notifications::{NotificationError, report_markdown};
use ferrosky_app::{CoreHandle, NotificationJobError};
use ferrosky_proto::{
    NotificationChannel, NotificationChannelInput, NotificationChannelList,
    NotificationDeliveryPage, NotificationRuleList, PageQuery, Problem, ProblemCode,
    ReportLanguage, ReportPage, ReportSendRequest, ReportSettings, Scope, SessionReport,
    ValidationErrorItem,
};
use serde::Deserialize;
use utoipa::{IntoParams, OpenApi};
use uuid::Uuid;

use super::images::BinaryBody;
use crate::extract::{IfMatch, Json, OptJson, Path, PreferWait, Query};
use crate::server::{BASE_PATH, RouteTable, job_response};
use crate::{ApiProblem, ApiResult, route};

/// Notification operations.
#[derive(OpenApi)]
#[openapi(paths(
    list_channels,
    create_channel,
    get_channel,
    replace_channel,
    delete_channel,
    test_channel,
    list_rules,
    list_deliveries,
    list_reports,
    latest_report,
    get_report,
    delete_report,
    report_picture,
    get_report_settings,
    replace_report_settings,
    close_report,
    send_report
))]
pub struct Doc;

/// Register the notification routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let t = route!(RouteTable::new(), GET "/notifications/channels" => list_channels, Scope::Read);
    let t = route!(t, POST "/notifications/channels" => create_channel, Scope::Admin);
    let t = route!(t, GET "/notifications/channels/{id}" => get_channel, Scope::Read);
    let t = route!(t, PUT "/notifications/channels/{id}" => replace_channel, Scope::Admin);
    let t = route!(t, DELETE "/notifications/channels/{id}" => delete_channel, Scope::Admin);
    let t = route!(t, POST "/notifications/channels/{id}/test" => test_channel, Scope::Control);
    let t = route!(t, GET "/notifications/rules" => list_rules, Scope::Read);
    let t = route!(t, GET "/notifications/deliveries" => list_deliveries, Scope::Read);
    let t = route!(t, GET "/notifications/reports" => list_reports, Scope::Read);
    let t = route!(t, POST "/notifications/reports" => close_report, Scope::Control);
    let t = route!(t, GET "/notifications/reports/latest" => latest_report, Scope::Read);
    let t = route!(t, GET "/notifications/reports/{id}" => get_report, Scope::Read);
    let t = route!(t, DELETE "/notifications/reports/{id}" => delete_report, Scope::Control);
    let t = route!(t, GET "/notifications/reports/{id}/pictures/{index}" => report_picture, Scope::Read);
    let t = route!(t, GET "/notifications/report-settings" => get_report_settings, Scope::Read);
    let t =
        route!(t, PUT "/notifications/report-settings" => replace_report_settings, Scope::Admin);
    route!(t, POST "/notifications/reports/{id}/send" => send_report, Scope::Control)
}

fn problem(error: NotificationError) -> ApiProblem {
    match error {
        NotificationError::NotFound(id) => {
            ApiProblem::new(ProblemCode::NotFound, format!("channel {id} not found"))
                .with_reason("notification-channel-not-found", &[("id", id.to_string())])
        }
        NotificationError::ReportNotFound(id) => {
            ApiProblem::new(ProblemCode::NotFound, format!("report {id} not found"))
                .with_reason("notification-report-not-found", &[("id", id.to_string())])
        }
        NotificationError::Invalid(violations) => ApiProblem::validation(
            violations
                .into_iter()
                .map(|v| ValidationErrorItem::new(v.pointer, v.message))
                .collect(),
        )
        .with_reason("notification-channel-invalid", &[]),
        NotificationError::Limit => {
            ApiProblem::new(ProblemCode::InvalidState, "the channel limit is reached")
                .with_reason("notification-channel-limit", &[])
        }
        NotificationError::PreconditionFailed { current_etag } => ApiProblem::new(
            ProblemCode::PreconditionFailed,
            "If-Match does not match the current ETag",
        )
        .with_reason("etag-mismatch", &[])
        .with("currentEtag", current_etag),
        NotificationError::NoSession => ApiProblem::new(
            ProblemCode::InvalidState,
            "no session with frames or a sequence run is open",
        )
        .with_reason("notification-report-no-session", &[]),
        NotificationError::CursorInvalid => {
            ApiProblem::new(ProblemCode::BadRequest, "invalid or expired cursor")
                .with_reason("cursor-invalid", &[])
        }
        NotificationError::Delivery { channel, source } => ApiProblem::new(
            ProblemCode::DriverError,
            format!("delivery to {channel} failed: {source}"),
        )
        .with_reason(
            "notification-delivery-failed",
            &[("channel", channel), ("detail", source.to_string())],
        ),
        NotificationError::Stopping => {
            ApiProblem::new(ProblemCode::Unavailable, "the daemon is shutting down")
                .with_reason("daemon-shutting-down", &[])
        }
        NotificationError::Store(message) => {
            tracing::error!(%message, "notification store failure");
            ApiProblem::new(ProblemCode::Internal, "notification store failure")
        }
    }
}

fn job_problem(error: NotificationJobError) -> ApiProblem {
    match error {
        NotificationJobError::Notification(error) => problem(error),
        NotificationJobError::Job(error) => ApiProblem::from(&error),
    }
}

fn tagged(channel: NotificationChannel, status: StatusCode) -> Response {
    let tag = IfMatch::etag_header(&channel.etag);
    let location = format!("{BASE_PATH}/notifications/channels/{}", channel.id);
    let mut response = (status, Json(channel)).into_response();
    response.headers_mut().insert(header::ETAG, tag);
    if status == StatusCode::CREATED
        && let Ok(value) = HeaderValue::from_str(&location)
    {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

fn expected(condition: &IfMatch) -> Option<&str> {
    condition.0.as_deref()
}

/// List notification channels (where alerts are sent).
#[utoipa::path(get, path = "/notifications/channels", operation_id = "listNotificationChannels", tag = "notifications",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Channels in creation order; secrets are write-only", body = NotificationChannelList))
)]
async fn list_channels(State(core): State<CoreHandle>) -> Json<NotificationChannelList> {
    Json(NotificationChannelList {
        items: core
            .notifications()
            .channels()
            .iter()
            .map(ferrosky_app::notifications::ChannelRecord::view)
            .collect(),
    })
}

/// Add a notification channel for push, chat or email alerts.
#[utoipa::path(post, path = "/notifications/channels", operation_id = "createNotificationChannel", tag = "notifications",
    security(("bearer" = ["admin"])),
    request_body = NotificationChannelInput,
    responses(
        (status = 201, description = "Channel created", body = NotificationChannel,
            headers(("ETag" = String, description = "Channel revision"), ("Location" = String, description = "Channel URL"))),
        (status = 409, description = "Channel limit reached (notification-channel-limit)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid channel, with JSON Pointers (notification-channel-invalid)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn create_channel(
    State(core): State<CoreHandle>,
    Json(input): Json<NotificationChannelInput>,
) -> ApiResult<Response> {
    let record = core
        .notifications()
        .create_channel(&input)
        .await
        .map_err(problem)?;
    Ok(tagged(record.view(), StatusCode::CREATED))
}

/// Settings of one notification channel.
#[utoipa::path(get, path = "/notifications/channels/{id}", operation_id = "getNotificationChannel", tag = "notifications",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Channel id")),
    responses(
        (status = 200, description = "The channel", body = NotificationChannel, headers(("ETag" = String))),
        (status = 404, description = "Unknown channel (notification-channel-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_channel(State(core): State<CoreHandle>, Path(id): Path<Uuid>) -> ApiResult<Response> {
    let record = core.notifications().channel(id).map_err(problem)?;
    Ok(tagged(record.view(), StatusCode::OK))
}

/// Change a notification channel.
#[utoipa::path(put, path = "/notifications/channels/{id}", operation_id = "replaceNotificationChannel", tag = "notifications",
    security(("bearer" = ["admin"])),
    params(("id" = Uuid, Path, description = "Channel id"), ("If-Match" = Option<String>, Header, description = "ETag of the channel")),
    request_body = NotificationChannelInput,
    responses(
        (status = 200, description = "The new channel; a secret left out keeps its stored value", body = NotificationChannel, headers(("ETag" = String))),
        (status = 404, description = "Unknown channel", body = Problem, content_type = "application/problem+json"),
        (status = 412, description = "Stale If-Match (etag-mismatch)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid channel (notification-channel-invalid)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn replace_channel(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    condition: IfMatch,
    Json(input): Json<NotificationChannelInput>,
) -> ApiResult<Response> {
    let record = core
        .notifications()
        .replace_channel(id, expected(&condition), &input)
        .await
        .map_err(problem)?;
    Ok(tagged(record.view(), StatusCode::OK))
}

/// Delete a notification channel.
#[utoipa::path(delete, path = "/notifications/channels/{id}", operation_id = "deleteNotificationChannel", tag = "notifications",
    security(("bearer" = ["admin"])),
    params(("id" = Uuid, Path, description = "Channel id"), ("If-Match" = Option<String>, Header, description = "ETag of the channel")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "Unknown channel", body = Problem, content_type = "application/problem+json"),
        (status = 412, description = "Stale If-Match (etag-mismatch)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn delete_channel(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    condition: IfMatch,
) -> ApiResult<StatusCode> {
    core.notifications()
        .delete_channel(id, expected(&condition))
        .await
        .map_err(problem)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Send a test message to a notification channel.
#[utoipa::path(post, path = "/notifications/channels/{id}/test", operation_id = "testNotificationChannel", tag = "notifications",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Channel id"), ("Prefer" = Option<String>, Header, description = "wait=N")),
    responses(
        (status = 202, description = "Job `notifications.test`; it fails with notification-delivery-failed when the service refuses", body = ferrosky_proto::Job),
        (status = 404, description = "Unknown channel", body = Problem, content_type = "application/problem+json")
    )
)]
async fn test_channel(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    wait: PreferWait,
) -> ApiResult<Response> {
    let job = core.notification_test_job(id).map_err(job_problem)?;
    Ok(job_response(&core, job, wait).await)
}

/// List which events send notifications.
#[utoipa::path(get, path = "/notifications/rules", operation_id = "listNotificationRules", tag = "notifications",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "The events that can raise a notification", body = NotificationRuleList))
)]
async fn list_rules(State(core): State<CoreHandle>) -> Json<NotificationRuleList> {
    Json(NotificationRuleList {
        items: core.notifications().rules(),
    })
}

/// History of sent and failed notifications.
#[utoipa::path(get, path = "/notifications/deliveries", operation_id = "listNotificationDeliveries", tag = "notifications",
    security(("bearer" = ["read"])),
    params(("limit" = Option<u32>, Query, description = "Page size (default 50, max 500)"), ("cursor" = Option<String>, Query, description = "From nextCursor")),
    responses(
        (status = 200, description = "Recent deliveries, newest first, with the queue counters", body = NotificationDeliveryPage),
        (status = 400, description = "Invalid cursor (cursor-invalid)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn list_deliveries(
    State(core): State<CoreHandle>,
    Query(page): Query<PageQuery>,
) -> ApiResult<Json<NotificationDeliveryPage>> {
    core.notifications()
        .deliveries(page.effective_limit() as usize, page.cursor.as_deref())
        .map(Json)
        .map_err(problem)
}

/// List the reports of past imaging sessions.
#[utoipa::path(get, path = "/notifications/reports", operation_id = "listSessionReports", tag = "notifications",
    security(("bearer" = ["read"])),
    params(("limit" = Option<u32>, Query, description = "Page size (default 50, max 500)"), ("cursor" = Option<String>, Query, description = "From nextCursor")),
    responses(
        (status = 200, description = "Stored reports, newest first (the newest 365 are kept)", body = ReportPage),
        (status = 400, description = "Invalid cursor (cursor-invalid)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn list_reports(
    State(core): State<CoreHandle>,
    Query(page): Query<PageQuery>,
) -> ApiResult<Json<ReportPage>> {
    core.notifications()
        .reports(page.effective_limit() as usize, page.cursor.as_deref())
        .map(Json)
        .map_err(problem)
}

/// `?format=` and `?lang=` of a report read.
#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
struct ReportFormat {
    /// `json` (default), `markdown` or `html`.
    format: Option<String>,
    /// Language of the `html` page, `en` or `de` (default: the report settings).
    lang: Option<String>,
    /// Leave the details out of the `json` form with `false` (default: `true`).
    details: Option<bool>,
}

/// The report in the requested format.
async fn render(core: &CoreHandle, id: Uuid, query: &ReportFormat) -> ApiResult<Response> {
    let language = match query.lang.as_deref() {
        None => None,
        Some("en") => Some(ReportLanguage::En),
        Some("de") => Some(ReportLanguage::De),
        Some(_) => {
            return Err(ApiProblem::validation_one("/lang", "lang must be en or de"));
        }
    };
    let service = core.notifications();
    match query.format.as_deref().unwrap_or("json") {
        "json" => {
            let report = if query.details == Some(false) {
                service.report(id)
            } else {
                service.report_details(id).await
            }
            .map_err(problem)?;
            Ok(Json(report.as_ref().clone()).into_response())
        }
        "markdown" => {
            let report = service.report_details(id).await.map_err(problem)?;
            Ok((
                [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
                report_markdown(&report),
            )
                .into_response())
        }
        "html" => {
            let page = service.report_page(id, language).await.map_err(problem)?;
            Ok((
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    // The page has inline styles and pictures and nothing else.
                    (
                        header::CONTENT_SECURITY_POLICY,
                        "default-src 'none'; style-src 'unsafe-inline'; img-src data:",
                    ),
                ],
                page,
            )
                .into_response())
        }
        _ => Err(ApiProblem::validation_one(
            "/format",
            "format must be json, markdown or html",
        )),
    }
}

/// Summary report of the most recent imaging session.
#[utoipa::path(get, path = "/notifications/reports/latest", operation_id = "getLatestSessionReport", tag = "notifications",
    security(("bearer" = ["read"])),
    params(ReportFormat),
    responses(
        (status = 200, description = "The newest report", body = SessionReport, content_type = "application/json"),
        (status = 404, description = "No report yet (notification-report-not-found)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Unknown format or language", body = Problem, content_type = "application/problem+json")
    )
)]
async fn latest_report(
    State(core): State<CoreHandle>,
    Query(query): Query<ReportFormat>,
) -> ApiResult<Response> {
    let report = core.notifications().latest_report().ok_or_else(|| {
        ApiProblem::new(ProblemCode::NotFound, "no session report exists yet").with_reason(
            "notification-report-not-found",
            &[("id", "latest".to_owned())],
        )
    })?;
    render(&core, report.id, &query).await
}

/// Summary report of one imaging session.
#[utoipa::path(get, path = "/notifications/reports/{id}", operation_id = "getSessionReport", tag = "notifications",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Report id"), ReportFormat),
    responses(
        (status = 200, description = "The report", body = SessionReport, content_type = "application/json"),
        (status = 404, description = "Unknown report (notification-report-not-found)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Unknown format or language", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_report(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    Query(query): Query<ReportFormat>,
) -> ApiResult<Response> {
    render(&core, id, &query).await
}

/// Delete the report of an imaging session. Pictures and saved pages stay.
#[utoipa::path(delete, path = "/notifications/reports/{id}", operation_id = "deleteSessionReport", tag = "notifications",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Report id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "Unknown report (notification-report-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn delete_report(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    core.notifications()
        .delete_report(id)
        .await
        .map_err(problem)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Picture of a target in a session report: its sharpest frame.
#[utoipa::path(get, path = "/notifications/reports/{id}/pictures/{index}", operation_id = "getSessionReportPicture", tag = "notifications",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Report id"), ("index" = u16, Path, description = "Index of the target in `targets`")),
    responses(
        (status = 200, description = "JPEG, at most 1024 px wide", body = BinaryBody, content_type = "image/jpeg"),
        (status = 404, description = "Unknown report, or no picture for this target (notification-report-no-picture)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn report_picture(
    State(core): State<CoreHandle>,
    Path((id, index)): Path<(Uuid, u16)>,
) -> ApiResult<Response> {
    let jpeg = core
        .notifications()
        .report_picture(id, usize::from(index))
        .await
        .map_err(problem)?
        .ok_or_else(|| {
            ApiProblem::new(ProblemCode::NotFound, "the report has no picture there")
                .with_reason("notification-report-no-picture", &[])
        })?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "private, max-age=86400, immutable"),
        ],
        jpeg,
    )
        .into_response())
}

/// How session reports are written and sent.
#[utoipa::path(get, path = "/notifications/report-settings", operation_id = "getReportSettings", tag = "notifications",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "The settings", body = ReportSettings))
)]
async fn get_report_settings(State(core): State<CoreHandle>) -> Json<ReportSettings> {
    Json(core.notifications().report_settings())
}

/// Change how session reports are written and sent.
#[utoipa::path(put, path = "/notifications/report-settings", operation_id = "replaceReportSettings", tag = "notifications",
    security(("bearer" = ["admin"])),
    request_body = ReportSettings,
    responses((status = 200, description = "The new settings; a field left out gets its default", body = ReportSettings))
)]
async fn replace_report_settings(
    State(core): State<CoreHandle>,
    Json(settings): Json<ReportSettings>,
) -> ApiResult<Json<ReportSettings>> {
    core.notifications()
        .set_report_settings(settings)
        .await
        .map_err(problem)?;
    Ok(Json(settings))
}

/// Close the current imaging session and create its report now.
#[utoipa::path(post, path = "/notifications/reports", operation_id = "closeSessionReport", tag = "notifications",
    security(("bearer" = ["control"])),
    responses(
        (status = 201, description = "The open session was closed and stored", body = SessionReport, headers(("Location" = String))),
        (status = 409, description = "Nothing to report (notification-report-no-session)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn close_report(State(core): State<CoreHandle>) -> ApiResult<Response> {
    let report = core.notifications().close_report().await.map_err(problem)?;
    let location = format!("{BASE_PATH}/notifications/reports/{}", report.id);
    Ok(crate::server::created(&location, report.as_ref()))
}

/// Send a session report to notification channels.
#[utoipa::path(post, path = "/notifications/reports/{id}/send", operation_id = "sendSessionReport", tag = "notifications",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Report id"), ("Prefer" = Option<String>, Header, description = "wait=N")),
    request_body(content = Option<ReportSendRequest>, description = "Channels to send to (default: every enabled channel)"),
    responses(
        (status = 202, description = "Job `notifications.send-report`; it fails with notification-delivery-failed only when no channel accepted the message", body = ferrosky_proto::Job),
        (status = 404, description = "Unknown report or channel", body = Problem, content_type = "application/problem+json")
    )
)]
async fn send_report(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    wait: PreferWait,
    OptJson(request): OptJson<ReportSendRequest>,
) -> ApiResult<Response> {
    let channels = request.and_then(|r| r.channel_ids);
    let job = core
        .notification_send_report_job(id, channels)
        .map_err(job_problem)?;
    Ok(job_response(&core, job, wait).await)
}
