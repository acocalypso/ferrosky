// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Typed delivery errors.

/// Why a delivery failed. Messages never contain credentials or full URLs.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NotifyError {
    /// The service did not answer in time.
    #[error("the service did not answer in time")]
    Timeout,
    /// The service could not be reached (DNS, connection, TLS).
    #[error("the service could not be reached: {0}")]
    Connect(String),
    /// A 4xx answer: the service refused the message. Retrying will not help.
    #[error("the service rejected the message (HTTP {status}): {detail}")]
    Rejected {
        /// HTTP status.
        status: u16,
        /// Short excerpt of the answer.
        detail: String,
    },
    /// A 429 answer: too many messages.
    #[error("the service is rate limiting this client (HTTP 429)")]
    RateLimited,
    /// A 5xx answer: the service has a problem. Retrying may help.
    #[error("the service is unavailable (HTTP {status}): {detail}")]
    Unavailable {
        /// HTTP status.
        status: u16,
        /// Short excerpt of the answer.
        detail: String,
    },
    /// The mail server refused the sign-in or the message. Retrying will not help.
    #[error("the mail server refused the message: {0}")]
    MailRejected(String),
    /// The mail server asks to try again later.
    #[error("the mail server cannot take the message now: {0}")]
    MailDeferred(String),
    /// The channel configuration cannot be used.
    #[error("invalid channel configuration: {0}")]
    Invalid(String),
}

impl NotifyError {
    /// A later attempt can succeed: timeouts, connection errors, 429 and 5xx.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Timeout
                | Self::Connect(_)
                | Self::RateLimited
                | Self::Unavailable { .. }
                | Self::MailDeferred(_)
        )
    }

    /// Stable machine-readable class: `timeout`, `connect`, `rejected`, `rateLimited`,
    /// `unavailable` or `invalid`.
    #[must_use]
    pub fn class(&self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Connect(_) => "connect",
            Self::Rejected { .. } | Self::MailRejected(_) => "rejected",
            Self::RateLimited => "rateLimited",
            Self::Unavailable { .. } | Self::MailDeferred(_) => "unavailable",
            Self::Invalid(_) => "invalid",
        }
    }

    /// Map a transport error. The URL is removed first: it can carry a token.
    pub(crate) fn from_transport(error: reqwest::Error) -> Self {
        let error = error.without_url();
        if error.is_timeout() {
            Self::Timeout
        } else if error.is_builder() {
            Self::Invalid(error.to_string())
        } else {
            Self::Connect(error.to_string())
        }
    }

    /// Map a non-success HTTP answer.
    pub(crate) fn from_status(status: u16, body: &str) -> Self {
        let detail = excerpt(body);
        match status {
            429 => Self::RateLimited,
            500..=599 => Self::Unavailable { status, detail },
            _ => Self::Rejected { status, detail },
        }
    }
}

/// First 160 characters of an answer without control characters.
fn excerpt(body: &str) -> String {
    let clean: String = body
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(160)
        .collect();
    clean.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_mapping_and_retry_classes() {
        assert_eq!(NotifyError::from_status(429, ""), NotifyError::RateLimited);
        assert!(matches!(
            NotifyError::from_status(404, "no topic"),
            NotifyError::Rejected { status: 404, .. }
        ));
        assert!(matches!(
            NotifyError::from_status(503, "down"),
            NotifyError::Unavailable { status: 503, .. }
        ));
        assert!(!NotifyError::from_status(403, "").is_retryable());
        assert!(NotifyError::from_status(502, "").is_retryable());
        assert!(NotifyError::Timeout.is_retryable());
        assert!(!NotifyError::Invalid("x".into()).is_retryable());
    }

    #[test]
    fn excerpt_is_short_and_single_line() {
        let long = "a\nb".repeat(200);
        let e = excerpt(&long);
        assert!(e.chars().count() <= 160);
        assert!(!e.contains('\n'));
    }
}
