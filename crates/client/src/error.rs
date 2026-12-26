// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Client errors.

use ferrosky_proto::{Problem, ProblemCode};
use uuid::Uuid;

/// Everything that can go wrong talking to a Ferrosky daemon.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The server answered with an RFC 9457 problem document.
    #[error("{}", problem_text(.0))]
    Problem(Problem),
    /// Transport-level HTTP failure (connect, timeout, TLS, body read).
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    /// WebSocket failure.
    #[error("websocket error: {0}")]
    Ws(String),
    /// A response body or TLS certificate could not be decoded.
    #[error("decode error: {0}")]
    Decode(String),
    /// A non-success status without a problem body.
    #[error("unexpected status {status}: {body}")]
    Status {
        /// HTTP status.
        status: u16,
        /// Start of the body.
        body: String,
    },
    /// A client-side wait ran out of time.
    #[error("timed out")]
    Timeout,
    /// The job was cancelled before it succeeded.
    #[error("job {0} was cancelled")]
    JobCancelled(Uuid),
    /// The base URL or a path could not be turned into a request URL.
    #[error("invalid url: {0}")]
    InvalidUrl(String),
    /// Local file I/O failed (image downloads).
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl ClientError {
    /// The problem code when this is a server problem.
    #[must_use]
    pub fn code(&self) -> Option<ProblemCode> {
        match self {
            Self::Problem(p) => Some(p.code),
            _ => None,
        }
    }

    /// The stable reason id of a server problem (`reason` member), when the server sent one.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        self.problem()?.reason.as_deref()
    }

    /// The named arguments of [`ClientError::reason`] (empty without a reason).
    #[must_use]
    pub fn reason_args(&self) -> Option<&std::collections::BTreeMap<String, String>> {
        self.problem().map(|problem| &problem.reason_args)
    }

    /// The problem document when this is a server problem.
    #[must_use]
    pub fn problem(&self) -> Option<&Problem> {
        match self {
            Self::Problem(p) => Some(p),
            _ => None,
        }
    }
}

/// `title (code): detail`, followed by the individual validation errors (`errors[]`) so
/// a client shows why a request was rejected, not only that it was.
fn problem_text(problem: &Problem) -> String {
    let mut text = format!(
        "{} ({}): {}",
        problem.title,
        problem.code.as_str(),
        problem.detail.as_deref().unwrap_or("")
    );
    let items = problem
        .extensions
        .get("errors")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let message = item.get("message")?.as_str()?;
            let pointer = item.get("pointer").and_then(serde_json::Value::as_str);
            Some(match pointer {
                Some(pointer) if !pointer.is_empty() => format!("{pointer}: {message}"),
                _ => message.to_owned(),
            })
        })
        .collect::<Vec<_>>();
    if !items.is_empty() {
        text.push_str(" — ");
        text.push_str(&items.join("; "));
    }
    text
}

#[cfg(test)]
mod problem_text_tests {
    use super::*;

    #[test]
    fn reason_is_exposed() {
        let problem: Problem = serde_json::from_value(serde_json::json!({
            "type": "https://ferrosky.org/problems/invalid-state",
            "title": "Invalid state",
            "status": 409,
            "code": "invalid-state",
            "detail": "the mount is parked",
            "reason": "mount-parked",
            "reasonArgs": {"job": "x"}
        }))
        .unwrap();
        let error = ClientError::Problem(problem);
        assert_eq!(error.reason(), Some("mount-parked"));
        assert_eq!(error.reason_args().unwrap()["job"], "x");
        assert_eq!(ClientError::Timeout.reason(), None);
    }

    #[test]
    fn validation_errors_are_part_of_the_message() {
        let problem: Problem = serde_json::from_value(serde_json::json!({
            "type": "https://ferrosky.org/problems/validation-failed",
            "title": "Validation failed",
            "status": 422,
            "code": "validation-failed",
            "detail": "request validation failed",
            "errors": [
                {"pointer": "", "message": "the mount cannot slew to a horizontal start position"},
                {"pointer": "/exposureS", "message": "must be positive"}
            ]
        }))
        .unwrap();
        let text = ClientError::Problem(problem).to_string();
        assert!(text.ends_with(
            " — the mount cannot slew to a horizontal start position; /exposureS: must be positive"
        ));
        assert!(
            text.starts_with("Validation failed (validation-failed): request validation failed")
        );
    }
}
