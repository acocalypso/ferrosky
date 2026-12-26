// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Turn the raw answer of an operation into a tool result.

use crate::backend::OperationOutcome;
use serde_json::{Value, json};
use std::fmt::Write as _;

/// Largest text block returned to the model.
const MAX_TEXT_BYTES: usize = 1024 * 1024;

/// A tool result without protocol types.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolOutput {
    /// The call failed (`isError`).
    pub is_error: bool,
    /// Text blocks.
    pub text: Vec<String>,
    /// Structured content: the JSON body when it is an object.
    pub structured: Option<Value>,
    /// Images as `(mime type, bytes)`, returned as image content after the text.
    pub images: Vec<(String, Vec<u8>)>,
}

impl ToolOutput {
    /// An error result with one text block.
    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            is_error: true,
            text: vec![message.into()],
            structured: None,
            images: Vec::new(),
        }
    }

    /// A success result for a JSON value.
    #[must_use]
    pub fn json(value: Value) -> Self {
        let text = value.to_string();
        Self {
            is_error: false,
            text: vec![text],
            structured: value.is_object().then_some(value),
            images: Vec::new(),
        }
    }
}

fn is_json(content_type: &str) -> bool {
    content_type == "application/json" || content_type.ends_with("+json")
}

/// Convert an outcome. Problems (4xx and 5xx) become error results that carry the reason, the
/// code and the detail; the full problem document follows as a second block.
#[must_use]
pub fn from_outcome(outcome: &OperationOutcome) -> ToolOutput {
    let content_type = outcome.content_type.as_deref().unwrap_or_default();
    let body_json: Option<Value> = is_json(content_type)
        .then(|| serde_json::from_slice(&outcome.body).ok())
        .flatten();
    if outcome.status >= 400 {
        return problem(outcome, body_json);
    }
    let mut out = match body_json {
        Some(value) => ToolOutput::json(value),
        None if outcome.body.is_empty() => ToolOutput {
            is_error: false,
            text: vec![format!("OK ({})", outcome.status)],
            structured: None,
            images: Vec::new(),
        },
        None if content_type.starts_with("text/") => {
            let mut text = String::from_utf8_lossy(&outcome.body).into_owned();
            if text.len() > MAX_TEXT_BYTES {
                let mut end = MAX_TEXT_BYTES;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                text.push_str("\n[truncated]");
            }
            ToolOutput {
                is_error: false,
                text: vec![text],
                structured: None,
                images: Vec::new(),
            }
        }
        None => ToolOutput {
            is_error: false,
            text: vec![format!(
                "{} bytes of `{}` were not returned. Fetch them with the REST API.",
                outcome.body.len(),
                if content_type.is_empty() {
                    "unknown content"
                } else {
                    content_type
                }
            )],
            structured: None,
            images: Vec::new(),
        },
    };
    if out.text.first().is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
        out = ToolOutput {
            is_error: false,
            text: vec![format!(
                "The response is {} bytes, too large to return. Narrow the request.",
                outcome.body.len()
            )],
            structured: None,
            images: Vec::new(),
        };
    }
    if let Some((_, location)) = outcome.headers.iter().find(|(k, _)| k == "location") {
        out.text.push(format!("Location: {location}"));
    }
    out
}

/// The next step after a refusal, where a tool offers one.
fn next_step(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "no-device-connected" => {
            "Connect it with `connect_device`, or everything with `connect_equipment`."
        }
        "no-device-selected" => {
            "The profile names no device for it: `connect_device` takes a `device_id`."
        }
        "guider-not-connected" => "Connect it with `connect_device` and the device `guider`.",
        "resource-busy" => {
            "Wait for the job with `get_job` and `wait_seconds`, or end it with `cancel_job`."
        }
        _ => return None,
    })
}

fn problem(outcome: &OperationOutcome, document: Option<Value>) -> ToolOutput {
    let Some(doc) = document.filter(Value::is_object) else {
        let snippet = String::from_utf8_lossy(&outcome.body);
        let snippet: String = snippet.chars().take(500).collect();
        return ToolOutput::error(format!("HTTP {}: {snippet}", outcome.status));
    };
    let field = |name: &str| doc.get(name).and_then(Value::as_str);
    let reason = field("reason");
    let code = field("code").unwrap_or("error");
    let detail = field("detail").or_else(|| field("title")).unwrap_or("");
    let mut summary = format!("{} {code}", outcome.status);
    if let Some(reason) = reason {
        let _ = write!(summary, " [{reason}]");
    }
    if !detail.is_empty() {
        let _ = write!(summary, ": {detail}");
    }
    if let Some(step) = reason.and_then(next_step) {
        let _ = write!(summary, ". {step}");
    }
    ToolOutput {
        is_error: true,
        text: vec![summary, json!(doc).to_string()],
        structured: None,
        images: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(status: u16, ct: &str, body: &str) -> OperationOutcome {
        OperationOutcome {
            status,
            content_type: Some(ct.to_owned()),
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn json_object_becomes_structured_content() {
        let out = from_outcome(&outcome(200, "application/json", r#"{"a":1}"#));
        assert!(!out.is_error);
        assert_eq!(out.structured, Some(json!({"a": 1})));
        let out = from_outcome(&outcome(200, "application/json", "[1]"));
        assert_eq!(out.structured, None);
        assert_eq!(out.text, ["[1]"]);
    }

    #[test]
    fn problem_carries_reason_and_detail() {
        let body = r#"{"type":"about:blank","title":"Conflict","status":409,"code":"resource-busy","detail":"camera is busy","reason":"device-busy","blockingJobId":"j1"}"#;
        let out = from_outcome(&outcome(409, "application/problem+json", body));
        assert!(out.is_error);
        assert!(out.text[0].contains("device-busy"));
        assert!(out.text[0].contains("camera is busy"));
        assert!(out.text[1].contains("blockingJobId"));
        assert_eq!(out.structured, None);
    }

    #[test]
    fn empty_and_binary_bodies_are_described() {
        assert_eq!(
            from_outcome(&outcome(204, "", "")).text,
            ["OK (204)".to_owned()]
        );
        let out = from_outcome(&outcome(200, "image/png", "xx"));
        assert!(out.text[0].contains("image/png"));
    }
}
