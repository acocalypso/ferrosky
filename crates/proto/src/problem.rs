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
    /// Stable id of what is wrong with the value (`value-out-of-range`, ...), for clients that
    /// show it in their own language.
    #[serde(default)]
    pub reason: Option<String>,
    /// Named arguments of [`reason`](Self::reason), for example `min` and `max`.
    #[serde(default)]
    pub reason_args: BTreeMap<String, String>,
}

impl ValidationErrorItem {
    /// An item with the reason that follows from `message`.
    pub fn new(pointer: impl Into<String>, message: impl Into<String>) -> Self {
        let message = message.into();
        let (reason, args) = refusal_reason(&message);
        Self {
            pointer: pointer.into(),
            reason: Some(reason.to_owned()),
            reason_args: args
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
            message,
        }
    }
}

/// Every reason [`ValidationErrorItem::new`] gives; each has a text in the interfaces.
pub const VALUE_REASONS: &[&str] = &[
    "value-at-least",
    "value-at-most",
    "value-below",
    "value-duplicate",
    "value-empty",
    "value-flip-order",
    "value-hfd-order",
    "value-host",
    "value-invalid",
    "value-length",
    "value-odd",
    "value-out-of-range",
    "value-port-name",
    "value-positive",
    "value-required",
    "value-taken",
    "value-template-braces",
    "value-template-token",
    "value-topic",
    "value-unsupported",
    "value-url",
    "value-whole-number",
];

/// The limits of the type serde names, as in "invalid value: integer `300`, expected u8".
fn integer_type(message: &str) -> Option<(&'static str, Vec<(&'static str, String)>)> {
    let (found, expected) = message.split_once(", expected ")?;
    let (min, max) = match expected.split_whitespace().next()? {
        "u8" => (0, i64::from(u8::MAX)),
        "u16" => (0, i64::from(u16::MAX)),
        "u32" => (0, i64::from(u32::MAX)),
        "i32" => (i64::from(i32::MIN), i64::from(i32::MAX)),
        "u64" | "usize" if found.starts_with("invalid value: integer `-") => {
            return Some(("value-at-least", vec![("min", "0".to_owned())]));
        }
        "u64" | "usize" | "i64" => (0, 0),
        _ => return None,
    };
    if found.starts_with("invalid type: floating point") {
        return Some(("value-whole-number", Vec::new()));
    }
    (found.starts_with("invalid value: integer") && max > 0).then(|| {
        let limits = vec![("min", min.to_string()), ("max", max.to_string())];
        ("value-out-of-range", limits)
    })
}

/// The reason id and its arguments for the English text of a refused value.
///
/// The validators of the crates word a limit in a few fixed ways. A text without a known wording
/// is `value-invalid` and goes along as `detail`.
fn refusal_reason(message: &str) -> (&'static str, Vec<(&'static str, String)>) {
    let number = |text: &str| {
        let text = text
            .trim_start_matches(['[', '('])
            .trim_end_matches([']', ')', ',', '.']);
        text.parse::<f64>().is_ok().then(|| text.to_owned())
    };
    let first = |text: &str| number(text.split_whitespace().next().unwrap_or_default());
    // "between 1 and 5", "in [1, 5]", "in 1..=5", "1 to 64 characters"
    let range = |text: &str| -> Option<(String, String, bool)> {
        if let Some((_, rest)) = text.split_once("between ") {
            let (min, rest) = rest.split_once(" and ")?;
            return Some((number(min)?, first(rest)?, false));
        }
        if let Some((_, rest)) = text.split_once(" in ") {
            if let Some((min, max)) = rest.split_once("..=") {
                return Some((number(min)?, first(max)?, false));
            }
            let (min, max) = rest.split_once(", ")?;
            let open = max.split_whitespace().next()?.ends_with(')');
            return Some((number(min)?, first(max)?, open));
        }
        None
    };
    let length = |text: &str| -> Option<(String, String)> {
        let (before, rest) = text.split_once(" to ").or_else(|| text.split_once('–'))?;
        let min = number(before.split_whitespace().last()?)?;
        let max = first(rest)?;
        let unit = rest.split_whitespace().skip(1).take(2);
        unit.into_iter()
            .any(|word| word.starts_with("character"))
            .then_some((min, max))
    };
    if let Some(reason) = integer_type(message) {
        return reason;
    }
    if let Some(limits) = message.strip_prefix("must be an odd number from ")
        && let Some((min, max)) = limits.split_once(" to ")
    {
        let limits = vec![("min", min.to_owned()), ("max", max.to_owned())];
        return ("value-odd", limits);
    }
    if let Some((min, max)) = length(message) {
        return ("value-length", vec![("min", min), ("max", max)]);
    }
    if let Some((min, max, _)) = range(message) {
        return ("value-out-of-range", vec![("min", min), ("max", max)]);
    }
    let after = |words: &str| message.split_once(words).and_then(|(_, rest)| first(rest));
    if let Some(max) = after("at most ") {
        if message.contains("characters") {
            return ("value-length", vec![("min", "0".to_owned()), ("max", max)]);
        }
        return ("value-at-most", vec![("max", max)]);
    }
    if let Some(min) = after("at least ") {
        return ("value-at-least", vec![("min", min)]);
    }
    if let Some(max) = after("must be below ") {
        return ("value-below", vec![("max", max)]);
    }
    if let Some(token) = message.strip_prefix("unknown token ") {
        let name = token.trim_matches('\'').to_owned();
        return ("value-template-token", vec![("name", name)]);
    }
    match message {
        _ if message.starts_with("duplicate ") => ("value-duplicate", Vec::new()),
        "must not be empty" | "must be nonempty" => ("value-empty", Vec::new()),
        "must be positive"
        | "must be greater than zero"
        | "must be above zero"
        | "must be > 0"
        | "must be finite and positive"
        | "must be a positive encoder step count" => ("value-positive", Vec::new()),
        "must be 1 to 65535" => (
            "value-out-of-range",
            vec![("min", "1".to_owned()), ("max", "65535".to_owned())],
        ),
        "must be a host name or address" | "invalid INDI hostname or IP address" => {
            ("value-host", Vec::new())
        }
        "is not a port name" | "is not a port name or network address" => {
            ("value-port-name", Vec::new())
        }
        "must be greater than minHfdPx" => ("value-hfd-order", Vec::new()),
        "must not be before flipEarliestMinutes" => ("value-flip-order", Vec::new()),
        "must be nonnegative" | "must be >= 0" | "must be finite and non-negative" => {
            ("value-at-least", vec![("min", "0".to_owned())])
        }
        "is required" | "required" => ("value-required", Vec::new()),
        _ if message.ends_with(" is required") => ("value-required", Vec::new()),
        "must be an http or https URL" => ("value-url", Vec::new()),
        "1 to 64 letters, digits, hyphens or underscores" => ("value-topic", Vec::new()),
        "unmatched closing brace" | "unclosed opening brace" => {
            ("value-template-braces", Vec::new())
        }
        "another channel already has this name" => ("value-taken", Vec::new()),
        "setting is not supported by the camera" => ("value-unsupported", Vec::new()),
        _ => ("value-invalid", vec![("detail", message.to_owned())]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::too_many_lines, reason = "one table of wordings")]
    fn a_refused_value_gets_its_reason_from_the_wording_of_the_limit() {
        for (message, reason, args) in [
            (
                "must be between -80 and 40",
                "value-out-of-range",
                "max=40 min=-80",
            ),
            (
                "must be in [0, 360) degrees",
                "value-out-of-range",
                "max=360 min=0",
            ),
            (
                "must be in 0.01..=30",
                "value-out-of-range",
                "max=30 min=0.01",
            ),
            (
                "limit must be in 1..=500",
                "value-out-of-range",
                "max=500 min=1",
            ),
            (
                "must be 1 to 200 characters",
                "value-length",
                "max=200 min=1",
            ),
            (
                "a token name has 1 to 64 printable characters",
                "value-length",
                "max=64 min=1",
            ),
            ("at most 500 characters", "value-length", "max=500 min=0"),
            (
                "exposureS must be at most 3600",
                "value-at-most",
                "max=3600",
            ),
            (
                "exposureS must be at least 0.001",
                "value-at-least",
                "min=0.001",
            ),
            ("must be below 360", "value-below", "max=360"),
            (
                "invalid value: integer `300`, expected u8",
                "value-out-of-range",
                "max=255 min=0",
            ),
            (
                "invalid value: integer `-1`, expected u64",
                "value-at-least",
                "min=0",
            ),
            (
                "invalid type: floating point `2.5`, expected u32",
                "value-whole-number",
                "",
            ),
            (
                "must be an odd number from 5 to 31",
                "value-odd",
                "max=31 min=5",
            ),
            (
                "must be 1 to 65535",
                "value-out-of-range",
                "max=65535 min=1",
            ),
            ("must be > 0", "value-positive", ""),
            ("must be >= 0", "value-at-least", "min=0"),
            ("duplicate slot", "value-duplicate", ""),
            ("must be a host name or address", "value-host", ""),
            (
                "must be below maxAltDeg",
                "value-invalid",
                "detail=must be below maxAltDeg",
            ),
            ("must be nonnegative", "value-at-least", "min=0"),
            ("must not be empty", "value-empty", ""),
            ("the webhook URL is required", "value-required", ""),
            ("must be an http or https URL", "value-url", ""),
            (
                "1 to 64 letters, digits, hyphens or underscores",
                "value-topic",
                "",
            ),
            ("unknown token 'foo'", "value-template-token", "name=foo"),
            (
                "give 1 to 64 images",
                "value-invalid",
                "detail=give 1 to 64 images",
            ),
        ] {
            let item = ValidationErrorItem::new("/x", message);
            let found: Vec<_> = item
                .reason_args
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            assert_eq!(item.reason.as_deref(), Some(reason), "{message}");
            assert_eq!(found.join(" "), args, "{message}");
            assert!(VALUE_REASONS.contains(&reason));
        }
    }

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
