// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The message a channel sends.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// How urgent a message is. Services map it to priority, colour or tags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    /// Routine information (a sequence finished).
    #[default]
    Info,
    /// Needs attention soon (guiding lost, a prompt is waiting).
    Warning,
    /// Something failed or is unsafe.
    Error,
}

impl Severity {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// A file that goes with a message, for example the page of a night report.
#[derive(Clone, Debug)]
pub struct Attachment {
    /// File name: ASCII letters, digits, dots, hyphens and underscores.
    pub name: String,
    /// Media type.
    pub content_type: &'static str,
    /// Content.
    pub data: Bytes,
}

/// One notification.
#[derive(Clone, Debug)]
pub struct Message {
    /// Short headline.
    pub title: String,
    /// Longer text.
    pub body: String,
    /// Urgency.
    pub severity: Severity,
    /// What it is about (the rule id, for example `sequenceFailed`).
    pub topic: String,
    /// When the event happened.
    pub at: jiff::Timestamp,
    /// JPEG picture, if any.
    pub image: Option<Bytes>,
    /// A file, for the channels that can carry one (email and Discord).
    pub attachment: Option<Attachment>,
}

impl Message {
    /// A message without a picture.
    #[must_use]
    pub fn new(
        title: impl Into<String>,
        body: impl Into<String>,
        severity: Severity,
        topic: impl Into<String>,
        at: jiff::Timestamp,
    ) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            severity,
            topic: topic.into(),
            at,
            image: None,
            attachment: None,
        }
    }

    /// Attach a JPEG.
    #[must_use]
    pub fn with_image(mut self, jpeg: Bytes) -> Self {
        self.image = Some(jpeg);
        self
    }
}

/// `text` cut to at most `max` characters, with an ellipsis when it was longer.
pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_counts_characters() {
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip("äöüß", 3), "äö…");
        assert!(Severity::Error > Severity::Warning);
    }
}
