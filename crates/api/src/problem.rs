// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! RFC 9457 problem responses, request correlation and the `ErrorKind` mapping.

use std::sync::{Mutex, PoisonError};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use ferrosky_core::error::{DeviceError, ErrorKind};
use ferrosky_proto::{Problem, ProblemCode, ValidationErrorItem};
use serde::Serialize;

/// Media type of problem documents.
pub const PROBLEM_JSON: &str = "application/problem+json";

tokio::task_local! {
    /// Request id of the request being handled (set by [`request_context`]).
    static REQUEST_ID: String;
}

/// Request id of the current request, when inside [`request_context`].
#[must_use]
pub fn current_request_id() -> Option<String> {
    REQUEST_ID.try_with(Clone::clone).ok()
}

/// An error that renders as `application/problem+json`.
#[derive(Clone, Debug)]
pub struct ApiProblem(pub Problem);

/// Handler result alias.
pub type ApiResult<T> = Result<T, ApiProblem>;

impl ApiProblem {
    /// New problem for `code` with a detail message.
    pub fn new(code: ProblemCode, detail: impl Into<String>) -> Self {
        Self(Problem::new(code, detail))
    }

    /// Add an extension member (`blockingJobId`, `requiredScope`, ...).
    #[must_use]
    pub fn with(mut self, key: &str, v: impl Serialize) -> Self {
        if let Ok(v) = serde_json::to_value(v) {
            self.0.extensions.insert(key.to_owned(), v);
        }
        self
    }

    /// Attach a stable reason id (kebab-case) with named string arguments for localized clients.
    #[must_use]
    pub fn with_reason(mut self, id: &str, args: &[(&str, String)]) -> Self {
        self.0.reason = Some(id.to_owned());
        self.0.reason_args = args
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect();
        self
    }

    /// Set the `instance` URI explicitly (normally filled from the request id).
    #[must_use]
    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.0.instance = Some(instance.into());
        self
    }

    /// `422 validation-failed` with a JSON Pointer error list.
    #[must_use]
    pub fn validation(errors: Vec<ValidationErrorItem>) -> Self {
        let mut problem = Self::new(ProblemCode::ValidationFailed, "request validation failed");
        // The first item speaks for the request where a client shows one text.
        if let Some(first) = errors.first() {
            problem.0.reason.clone_from(&first.reason);
            problem.0.reason_args.clone_from(&first.reason_args);
        }
        problem.with("errors", errors)
    }

    /// Shorthand for `422 validation-failed` with one error.
    pub fn validation_one(pointer: &str, message: impl Into<String>) -> Self {
        Self::validation(vec![ValidationErrorItem::new(pointer, message)])
    }

    /// The problem code.
    #[must_use]
    pub fn code(&self) -> ProblemCode {
        self.0.code
    }

    /// HTTP status.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        StatusCode::from_u16(self.0.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl std::fmt::Display for ApiProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {}",
            self.0.code.as_str(),
            self.0.detail.as_deref().unwrap_or("")
        )
    }
}

impl std::error::Error for ApiProblem {}

/// What a problem response says, for the activity log.
#[derive(Clone)]
pub(crate) struct Summary(pub(crate) String);

impl IntoResponse for ApiProblem {
    fn into_response(mut self) -> Response {
        if self.0.instance.is_none() {
            self.0.instance = current_request_id().map(|id| format!("urn:request:{id}"));
        }
        let status = self.status();
        let body = serde_json::to_vec(&self.0).unwrap_or_default();
        let mut resp = Response::new(Body::from(body));
        *resp.status_mut() = status;
        resp.extensions_mut().insert(Summary(self.to_string()));
        resp.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
        if status == StatusCode::UNAUTHORIZED {
            resp.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        resp
    }
}

/// The single `ErrorKind` to problem mapping (API.md section 5).
///
/// | kind | code | status |
/// |---|---|---|
/// | `NotConnected`, `Disconnected` | `not-connected` | 409 |
/// | `Busy` | `resource-busy` | 409 |
/// | `Conflict`, `Cancelled` | `invalid-state` | 409 |
/// | `InvalidArgument` | `invalid-argument` | 400 |
/// | `NotSupported` | `not-supported` | 501 |
/// | `NotFound` | `not-found` | 404 |
/// | `Timeout` | `timeout` | 504 |
/// | `Driver` | `driver-error` | 502 |
/// | `Io`, `Internal` | `internal` (generic detail, original logged) | 500 |
#[must_use]
pub fn from_kind(kind: ErrorKind, detail: &str) -> ApiProblem {
    let code = match kind {
        ErrorKind::NotConnected | ErrorKind::Disconnected => ProblemCode::NotConnected,
        ErrorKind::Busy => ProblemCode::ResourceBusy,
        ErrorKind::Conflict | ErrorKind::Cancelled => ProblemCode::InvalidState,
        ErrorKind::InvalidArgument => ProblemCode::InvalidArgument,
        ErrorKind::NotSupported => ProblemCode::NotSupported,
        ErrorKind::NotFound => ProblemCode::NotFound,
        ErrorKind::Timeout => ProblemCode::Timeout,
        ErrorKind::Driver => ProblemCode::DriverError,
        ErrorKind::DeviceClaimed => ProblemCode::DeviceClaimed,
        ErrorKind::PeerReadOnly => ProblemCode::PeerReadOnly,
        ErrorKind::Io | ErrorKind::Internal => {
            log_internal(kind, detail);
            return ApiProblem::new(ProblemCode::Internal, "internal error");
        }
    };
    ApiProblem::new(code, detail)
}

/// Log an internal error once. A failed job is mapped again on every read of the job list, which
/// would fill the log with the same line.
fn log_internal(kind: ErrorKind, detail: &str) {
    static LAST: Mutex<String> = Mutex::new(String::new());
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if *last != detail {
        detail.clone_into(&mut last);
        tracing::error!(?kind, detail, "internal error mapped to problem");
    }
}

/// Carry the reason of a [`DeviceError`] onto the problem, except for internal errors, whose
/// detail is generic by design.
fn with_device_reason(mut problem: ApiProblem, e: &DeviceError) -> ApiProblem {
    if let Some(reason) = e
        .reason
        .as_ref()
        .filter(|_| problem.0.code != ProblemCode::Internal)
    {
        problem.0.reason = Some(reason.id.to_string());
        problem.0.reason_args.clone_from(&reason.args);
    }
    problem
}

impl From<DeviceError> for ApiProblem {
    fn from(e: DeviceError) -> Self {
        let problem = with_device_reason(from_kind(e.kind, &e.message), &e);
        if let Some(conflict) = e.source.as_ref().and_then(|source| {
            source.downcast_ref::<ferrosky_equipment::claims::DeviceClaimConflict>()
        }) {
            return problem.with("claimedBy", &conflict.owner);
        }
        problem
    }
}

/// Normalise a response that is an error but not a problem document
/// (axum's empty 404/405, plain-text rejections) into `application/problem+json`.
pub(crate) fn normalise(resp: Response) -> Response {
    let status = resp.status();
    if !(status.is_client_error() || status.is_server_error()) {
        return resp;
    }
    let is_problem = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with(PROBLEM_JSON));
    if is_problem {
        return resp;
    }
    let (code, detail) = match status {
        StatusCode::NOT_FOUND => (ProblemCode::NotFound, "no such route"),
        StatusCode::METHOD_NOT_ALLOWED => (ProblemCode::MethodNotAllowed, "method not allowed"),
        StatusCode::UNAUTHORIZED => (ProblemCode::Unauthenticated, "authentication required"),
        StatusCode::FORBIDDEN => (ProblemCode::Forbidden, "forbidden"),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            (ProblemCode::UnsupportedMediaType, "unsupported media type")
        }
        s if s.is_server_error() => (ProblemCode::Internal, "internal error"),
        _ => (ProblemCode::BadRequest, "bad request"),
    };
    let mut p = ApiProblem::new(code, detail);
    p.0.status = status.as_u16();
    let mut out = p.into_response();
    *out.status_mut() = status;
    // keep Allow and similar headers from the original response
    for (k, v) in resp.headers() {
        if k != header::CONTENT_TYPE && k != header::CONTENT_LENGTH {
            out.headers_mut().append(k.clone(), v.clone());
        }
    }
    out
}

/// Response extension of a relayed answer (the plugin proxy): [`request_context`] leaves an error
/// body as it is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Relayed;

/// Outermost middleware: sets/echoes `X-Request-Id` (client value if sane, else a `UUIDv7`),
/// makes it available to problem rendering and normalises non-problem error bodies.
pub async fn request_context(req: Request, next: Next) -> Response {
    let id = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.len() <= 128 && v.bytes().all(|b| b.is_ascii_graphic()))
        .map_or_else(|| uuid::Uuid::now_v7().to_string(), str::to_owned);
    // The MCP endpoint answers in its own protocol (JSON-RPC errors on 4xx); keep those bodies.
    let passthrough = req.uri().path() == crate::server::MCP_PATH;
    let fut = next.run(req);
    let mut resp = REQUEST_ID
        .scope(id.clone(), async move {
            let resp = fut.await;
            if passthrough || resp.extensions().get::<Relayed>().is_some() {
                resp
            } else {
                normalise(resp)
            }
        })
        .await;
    if let Ok(v) = HeaderValue::from_str(&id) {
        resp.headers_mut().insert("x-request-id", v);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_mapping_table() {
        let cases = [
            (ErrorKind::NotConnected, ProblemCode::NotConnected),
            (ErrorKind::Busy, ProblemCode::ResourceBusy),
            (ErrorKind::InvalidArgument, ProblemCode::InvalidArgument),
            (ErrorKind::NotSupported, ProblemCode::NotSupported),
            (ErrorKind::NotFound, ProblemCode::NotFound),
            (ErrorKind::Timeout, ProblemCode::Timeout),
            (ErrorKind::Cancelled, ProblemCode::InvalidState),
            (ErrorKind::Conflict, ProblemCode::InvalidState),
            (ErrorKind::Disconnected, ProblemCode::NotConnected),
            (ErrorKind::Driver, ProblemCode::DriverError),
            (ErrorKind::DeviceClaimed, ProblemCode::DeviceClaimed),
            (ErrorKind::PeerReadOnly, ProblemCode::PeerReadOnly),
            (ErrorKind::Io, ProblemCode::Internal),
            (ErrorKind::Internal, ProblemCode::Internal),
        ];
        for (k, c) in cases {
            assert_eq!(from_kind(k, "x").code(), c, "{k:?}");
        }
        let read_only = from_kind(ErrorKind::PeerReadOnly, "x");
        assert_eq!(read_only.0.status, 409);
        assert_eq!(read_only.0.code, ProblemCode::PeerReadOnly);
        assert_eq!(
            from_kind(ErrorKind::Io, "secret path").0.detail.as_deref(),
            Some("internal error")
        );
    }

    #[test]
    fn device_claim_conflict_contains_the_owner() {
        let error = ferrosky_equipment::claims::DeviceClaimConflict {
            owner: ferrosky_equipment::claims::ClaimOwner {
                instance: "rig-b".into(),
                pid: 8042,
            },
        };
        let problem = ApiProblem::from(DeviceError::from(error));
        assert_eq!(problem.code(), ProblemCode::DeviceClaimed);
        assert_eq!(problem.0.status, 409);
        assert_eq!(
            problem.0.extensions["claimedBy"],
            serde_json::json!({"instance":"rig-b","pid":8042})
        );
    }
}
