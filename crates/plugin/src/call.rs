// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What the daemon asks a plugin to do.

use crate::Host;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ferrosky_proto::plugin::{InstructionProgress, MAX_BODY_LEN, PluginMessage, ProxyResponse};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt;
use tokio_util::sync::CancellationToken;

/// Why something did not work, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    text: String,
    reason: Option<String>,
}

impl Failure {
    /// A failure with this text.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            reason: None,
        }
    }

    /// A failure with a stable, kebab-case reason id beside the text.
    pub fn with_reason(reason: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            reason: Some(reason.into()),
        }
    }

    /// The stable reason id, for example `resource-busy` from [`crate::Host::open_frames`].
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

// Not an `Error` itself, so that `?` works with every error.
impl<E: std::error::Error> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::new(error.to_string())
    }
}

/// A step of a sequence that runs now.
///
/// When the user skips the step or stops the sequence, [`Instruction::cancelled`] is cancelled and
/// the plugin has 10 seconds to end. Without a use of the token the function is simply dropped at
/// its next `await`.
#[derive(Clone, Debug)]
pub struct Instruction {
    /// The connection to the daemon.
    pub host: Host,
    /// The settings of the step, with defaults filled in.
    pub settings: Value,
    /// `{runId, containerId, itemId, target, filter}`.
    pub context: Value,
    pub(crate) id: u64,
    pub(crate) cancelled: CancellationToken,
    pub(crate) handled: CancellationToken,
}

impl Instruction {
    /// Show how far the step is, from 0 to 1 if known, with a short text.
    pub fn progress(&self, fraction: Option<f64>, text: impl Into<String>) {
        self.host
            .send_now(PluginMessage::InstructionProgress(InstructionProgress {
                id: self.id,
                fraction,
                message: Some(text.into()).filter(|text| !text.is_empty()),
            }));
    }

    /// Cancelled when the step should end. A function that takes the token is not dropped: it
    /// cleans up and returns by itself.
    #[must_use]
    pub fn cancelled(&self) -> CancellationToken {
        self.handled.cancel();
        self.cancelled.clone()
    }

    /// The settings as a type of the plugin.
    ///
    /// # Errors
    /// The settings do not fit the type.
    pub fn settings_as<T: DeserializeOwned>(&self) -> Result<T, Failure> {
        Ok(T::deserialize(&self.settings)?)
    }
}

/// The question whether a trigger fires. The daemon waits 2 seconds for the answer.
#[derive(Clone, Debug)]
pub struct Trigger {
    /// The connection to the daemon.
    pub host: Host,
    /// The settings of the trigger, with defaults filled in.
    pub settings: Value,
    /// The context of the step that is about to run.
    pub context: Value,
}

/// A call of a route of the plugin.
#[derive(Clone, Debug)]
pub struct Request {
    /// The connection to the daemon.
    pub host: Host,
    /// `GET`, `POST`, `PUT`, `PATCH` or `DELETE`.
    pub method: String,
    /// The path, starting with `/`.
    pub path: String,
    /// The query without `?`.
    pub query: Option<String>,
    /// Some of the headers, with names in lower case.
    pub headers: BTreeMap<String, String>,
    /// The body.
    pub body: Vec<u8>,
}

impl Request {
    /// The body as a type of the plugin.
    ///
    /// # Errors
    /// The body does not fit the type; [`Response::from`] makes a `400` of it.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Failure> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

/// The answer of a route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    /// HTTP status.
    pub status: u16,
    /// Headers with names in lower case.
    pub headers: BTreeMap<String, String>,
    /// The body, at most [`MAX_BODY_LEN`] bytes.
    pub body: Vec<u8>,
}

impl Response {
    /// `200` with a body of this media type, for example `image/jpeg`.
    #[must_use]
    pub fn new(media_type: &str, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            headers: BTreeMap::from([("content-type".to_owned(), media_type.to_owned())]),
            body,
        }
    }

    /// `200` with JSON.
    #[must_use]
    pub fn json(value: &impl Serialize) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self::new("application/json", body),
            Err(error) => Self::problem(500, &error.to_string()),
        }
    }

    /// `204` without a body.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            status: 204,
            headers: BTreeMap::new(),
            body: Vec::new(),
        }
    }

    /// An error as a problem document; Ferrosky shows `detail` to the user.
    #[must_use]
    pub fn problem(status: u16, detail: &str) -> Self {
        Self::problem_body(status, None, detail)
    }

    /// [`Response::problem`] with a stable reason id, which scripts can compare. Begin it with
    /// the id of your plugin, so that Ferrosky does not show its own text for it.
    #[must_use]
    pub fn problem_with_reason(status: u16, reason: &str, detail: &str) -> Self {
        Self::problem_body(status, Some(reason), detail)
    }

    fn problem_body(status: u16, reason: Option<&str>, detail: &str) -> Self {
        let mut body = json!({ "status": status, "title": "Plugin error", "detail": detail });
        if let Some(reason) = reason {
            body["reason"] = reason.into();
        }
        Self {
            status,
            ..Self::new("application/problem+json", body.to_string().into_bytes())
        }
    }

    pub(crate) fn message(self, id: u64) -> PluginMessage {
        let answer = if self.body.len() > MAX_BODY_LEN {
            Self::problem(500, "the answer of the plugin is too large")
        } else {
            self
        };
        PluginMessage::Response(ProxyResponse {
            id,
            status: answer.status,
            headers: answer.headers,
            body: (!answer.body.is_empty()).then(|| STANDARD.encode(answer.body)),
        })
    }
}

impl From<Failure> for Response {
    fn from(failure: Failure) -> Self {
        Self::problem_body(400, failure.reason(), &failure.text)
    }
}

impl From<Result<Response, Failure>> for Response {
    fn from(result: Result<Response, Failure>) -> Self {
        result.unwrap_or_else(Self::from)
    }
}
