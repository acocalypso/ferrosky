// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! RFC 9457 problem details.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;

/// Stable machine-readable problem code (kebab-case on the wire).
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum ProblemCode {
    /// Malformed request.
    BadRequest,
    /// Invalid argument.
    InvalidArgument,
    /// Missing or invalid credentials.
    Unauthenticated,
    /// Scope missing.
    Forbidden,
    /// Unknown resource.
    NotFound,
    /// Unknown device.
    DeviceNotFound,
    /// Unknown image.
    ImageNotFound,
    /// Unknown job.
    JobNotFound,
    /// Device not connected.
    NotConnected,
    /// Another device is already connected.
    AlreadyConnected,
    /// Resource claimed by another job.
    ResourceBusy,
    /// Operation invalid in the current state.
    InvalidState,
    /// A sequence is running.
    SequenceRunning,
    /// `If-Match` mismatch.
    PreconditionFailed,
    /// Unsupported request content type.
    UnsupportedMediaType,
    /// Semantic validation failure (with `errors`).
    ValidationFailed,
    /// Capability missing on the device.
    NotSupported,
    /// Driver failure.
    DriverError,
    /// Shutting down or backend missing.
    Unavailable,
    /// Operation timed out.
    Timeout,
    /// Internal error.
    Internal,
    /// Device claimed by another Ferrosky instance (`claimedBy`).
    DeviceClaimed,
    /// Follower attempted a leader-only write.
    PeerReadOnly,
    /// HTTP method not allowed on the route (additive).
    MethodNotAllowed,
    /// Too many failed attempts from this client; retry later (additive).
    TooManyRequests,
}

impl ProblemCode {
    /// All codes.
    pub const ALL: [ProblemCode; 25] = [
        Self::BadRequest,
        Self::InvalidArgument,
        Self::Unauthenticated,
        Self::Forbidden,
        Self::NotFound,
        Self::DeviceNotFound,
        Self::ImageNotFound,
        Self::JobNotFound,
        Self::NotConnected,
        Self::AlreadyConnected,
        Self::ResourceBusy,
        Self::InvalidState,
        Self::SequenceRunning,
        Self::PreconditionFailed,
        Self::UnsupportedMediaType,
        Self::ValidationFailed,
        Self::NotSupported,
        Self::DriverError,
        Self::Unavailable,
        Self::Timeout,
        Self::Internal,
        Self::DeviceClaimed,
        Self::PeerReadOnly,
        Self::MethodNotAllowed,
        Self::TooManyRequests,
    ];

    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "bad-request",
            Self::InvalidArgument => "invalid-argument",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not-found",
            Self::DeviceNotFound => "device-not-found",
            Self::ImageNotFound => "image-not-found",
            Self::JobNotFound => "job-not-found",
            Self::NotConnected => "not-connected",
            Self::AlreadyConnected => "already-connected",
            Self::ResourceBusy => "resource-busy",
            Self::InvalidState => "invalid-state",
            Self::SequenceRunning => "sequence-running",
            Self::PreconditionFailed => "precondition-failed",
            Self::UnsupportedMediaType => "unsupported-media-type",
            Self::ValidationFailed => "validation-failed",
            Self::NotSupported => "not-supported",
            Self::DriverError => "driver-error",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Internal => "internal",
            Self::DeviceClaimed => "device-claimed",
            Self::PeerReadOnly => "peer-read-only",
            Self::MethodNotAllowed => "method-not-allowed",
            Self::TooManyRequests => "too-many-requests",
        }
    }

    /// HTTP status of the code (API.md section 5).
    #[must_use]
    pub fn status(self) -> u16 {
        match self {
            Self::BadRequest | Self::InvalidArgument => 400,
            Self::Unauthenticated => 401,
            Self::Forbidden => 403,
            Self::NotFound | Self::DeviceNotFound | Self::ImageNotFound | Self::JobNotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::NotConnected
            | Self::AlreadyConnected
            | Self::ResourceBusy
            | Self::InvalidState
            | Self::SequenceRunning
            | Self::DeviceClaimed
            | Self::PeerReadOnly => 409,
            Self::PreconditionFailed => 412,
            Self::UnsupportedMediaType => 415,
            Self::TooManyRequests => 429,
            Self::ValidationFailed => 422,
            Self::Internal => 500,
            Self::NotSupported => 501,
            Self::DriverError => 502,
            Self::Unavailable => 503,
            Self::Timeout => 504,
        }
    }

    /// Short human title.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::BadRequest => "Bad request",
            Self::InvalidArgument => "Invalid argument",
            Self::Unauthenticated => "Unauthenticated",
            Self::Forbidden => "Forbidden",
            Self::NotFound => "Not found",
            Self::DeviceNotFound => "Device not found",
            Self::ImageNotFound => "Image not found",
            Self::JobNotFound => "Job not found",
            Self::NotConnected => "Not connected",
            Self::AlreadyConnected => "Already connected",
            Self::ResourceBusy => "Resource busy",
            Self::InvalidState => "Invalid state",
            Self::SequenceRunning => "Sequence running",
            Self::PreconditionFailed => "Precondition failed",
            Self::UnsupportedMediaType => "Unsupported media type",
            Self::ValidationFailed => "Validation failed",
            Self::NotSupported => "Not supported",
            Self::DriverError => "Driver error",
            Self::Unavailable => "Unavailable",
            Self::Timeout => "Timeout",
            Self::Internal => "Internal error",
            Self::DeviceClaimed => "Device claimed",
            Self::PeerReadOnly => "Peer read-only",
            Self::MethodNotAllowed => "Method not allowed",
            Self::TooManyRequests => "Too many requests",
        }
    }

    /// `type` URI of the problem.
    #[must_use]
    pub fn type_uri(self) -> String {
        format!("https://ferrosky.org/problems/{}", self.as_str())
    }
}

/// RFC 9457 problem document.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    /// Problem type URI.
    #[serde(rename = "type")]
    pub type_uri: String,
    /// Short title.
    pub title: String,
    /// HTTP status.
    pub status: u16,
    /// Stable code.
    pub code: ProblemCode,
    /// Occurrence-specific explanation.
    pub detail: Option<String>,
    /// Request correlation URI (`urn:request:<id>`).
    pub instance: Option<String>,
    /// Stable kebab-case reason id for localized client text (additive; absent when the error has
    /// no translatable reason). The English `detail` stays the fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Named arguments of the localized reason text.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reason_args: BTreeMap<String, String>,
    /// Code-specific extension members (`errors`, `blockingJobId`, `requiredScope`, ...).
    #[serde(flatten)]
    #[schema(value_type = Object)]
    pub extensions: serde_json::Map<String, serde_json::Value>,
}

impl Problem {
    /// Attach a reason id with named arguments.
    #[must_use]
    pub fn with_reason(
        mut self,
        id: impl Into<String>,
        args: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        self.reason = Some(id.into());
        self.reason_args = args.into_iter().collect();
        self
    }

    /// Build a problem for `code`.
    #[must_use]
    pub fn new(code: ProblemCode, detail: impl Into<String>) -> Self {
        Self {
            type_uri: code.type_uri(),
            title: code.title().to_owned(),
            status: code.status(),
            code,
            detail: Some(detail.into()),
            instance: None,
            reason: None,
            reason_args: BTreeMap::new(),
            extensions: serde_json::Map::new(),
        }
    }
}

/// One entry of the `errors` extension of `validation-failed`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ValidationErrorItem {
    /// JSON Pointer to the offending field.
    pub pointer: String,
    /// Message.
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_kebab_case() {
        for c in ProblemCode::ALL {
            let v = serde_json::to_value(c).unwrap();
            assert_eq!(v, serde_json::json!(c.as_str()));
        }
        assert_eq!(
            serde_json::to_value(ProblemCode::ResourceBusy).unwrap(),
            "resource-busy"
        );
    }

    #[test]
    fn none_is_not_skipped_and_extensions_flatten() {
        let mut p = Problem::new(ProblemCode::ResourceBusy, "busy");
        p.extensions
            .insert("blockingJobId".into(), serde_json::json!("x"));
        let v = serde_json::to_value(&p).unwrap();
        assert!(v["instance"].is_null());
        assert_eq!(v["blockingJobId"], "x");
        assert_eq!(v["status"], 409);
        assert_eq!(v["type"], "https://ferrosky.org/problems/resource-busy");
        let back: Problem = serde_json::from_value(v).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn reason_is_additive_camel_case() {
        let plain = serde_json::to_value(Problem::new(ProblemCode::Internal, "x")).unwrap();
        assert!(plain.get("reason").is_none() && plain.get("reasonArgs").is_none());
        let p = Problem::new(ProblemCode::ResourceBusy, "busy")
            .with_reason("mount-busy", [("job".to_owned(), "polar".to_owned())]);
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["reason"], "mount-busy");
        assert_eq!(v["reasonArgs"]["job"], "polar");
        let back: Problem = serde_json::from_value(v).unwrap();
        assert_eq!(back, p);
    }
}
