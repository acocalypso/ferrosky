// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! ntfy: `POST {server}/{topic}` with the text as body, or `PUT` with the JPEG as body.

use super::{Channel, execute};
use crate::message::clip;
use crate::{ChannelKind, Message, NotifyError, NtfyConfig, Severity};
use base64::Engine as _;
use futures::future::BoxFuture;
use std::time::Duration;

pub(super) struct Ntfy {
    config: NtfyConfig,
    http: reqwest::Client,
    timeout: Duration,
}

impl Ntfy {
    pub(super) fn new(config: NtfyConfig, http: reqwest::Client, timeout: Duration) -> Self {
        Self {
            config,
            http,
            timeout,
        }
    }

    fn url(&self) -> String {
        format!(
            "{}/{}",
            self.config.server.trim().trim_end_matches('/'),
            self.config.topic.trim()
        )
    }
}

/// Header value for text that may contain non-ASCII characters or line breaks: plain when
/// possible, else an RFC 2047 encoded word, which ntfy decodes.
fn header_text(text: &str) -> String {
    let single_line = text.replace(['\r', '\n'], " ");
    if single_line
        .chars()
        .all(|c| c.is_ascii() && !c.is_ascii_control())
    {
        return single_line;
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(single_line.as_bytes());
    format!("=?UTF-8?B?{encoded}?=")
}

fn priority(severity: Severity) -> &'static str {
    match severity {
        Severity::Info => "3",
        Severity::Warning => "4",
        Severity::Error => "5",
    }
}

fn tags(severity: Severity) -> &'static str {
    match severity {
        Severity::Info => "telescope",
        Severity::Warning => "warning",
        Severity::Error => "rotating_light",
    }
}

impl Channel for Ntfy {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Ntfy
    }

    fn send<'a>(&'a self, message: &'a Message) -> BoxFuture<'a, Result<(), NotifyError>> {
        Box::pin(async move {
            let title = clip(&message.title, 250);
            let text = clip(&message.body, 4000);
            let mut request = match &message.image {
                Some(jpeg) => self
                    .http
                    .put(self.url())
                    .header("Filename", "ferrosky.jpg")
                    .header("Message", header_text(&clip(&text, 1000)))
                    .body(jpeg.clone()),
                None => self.http.post(self.url()).body(text),
            };
            request = request
                .header("Title", header_text(&title))
                .header("Priority", priority(message.severity))
                .header("Tags", tags(message.severity));
            if let Some(token) = &self.config.token {
                request = request.bearer_auth(token.expose());
            }
            execute(request, self.timeout).await.map(|_| ())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{build, fake};
    use crate::{ChannelConfig, NotifyError};
    use std::time::Duration;

    fn config(url: &str) -> ChannelConfig {
        ChannelConfig::Ntfy(crate::NtfyConfig {
            server: url.to_owned(),
            topic: "astro-night".into(),
            token: Some(crate::Secret::new("tk_secret")),
        })
    }

    #[tokio::test]
    async fn posts_text_with_headers() {
        let server = fake::serve(200, "{}", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        channel.send(&fake::message()).await.unwrap();
        let seen = server.only();
        assert_eq!(seen.method, "POST");
        assert_eq!(seen.path, "/astro-night");
        assert_eq!(seen.headers["priority"], "5");
        assert_eq!(seen.headers["tags"], "rotating_light");
        assert_eq!(seen.headers["authorization"], "Bearer tk_secret");
        assert_eq!(seen.headers["title"], "Sequence failed");
        assert_eq!(
            String::from_utf8_lossy(&seen.body),
            "Capture failed: Größe\nsecond line"
        );
    }

    #[tokio::test]
    async fn attaches_the_jpeg_with_put() {
        let server = fake::serve(200, "{}", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        let message = fake::message().with_image(bytes::Bytes::from_static(&[0xFF, 0xD8, 0xFF]));
        channel.send(&message).await.unwrap();
        let seen = server.only();
        assert_eq!(seen.method, "PUT");
        assert_eq!(seen.headers["filename"], "ferrosky.jpg");
        assert_eq!(&seen.body[..], &[0xFF, 0xD8, 0xFF]);
        // The message travels in a header: single line, non-ASCII as an encoded word.
        let header = seen.headers["message"].to_str().unwrap();
        assert!(header.starts_with("=?UTF-8?B?"), "{header}");
    }

    #[tokio::test]
    async fn maps_errors() {
        let refused = fake::serve(403, "forbidden", Duration::ZERO).await;
        let channel = build(&config(&refused.url), &reqwest::Client::new()).unwrap();
        assert!(matches!(
            channel.send(&fake::message()).await,
            Err(NotifyError::Rejected { status: 403, .. })
        ));
        let down = fake::serve(503, "down", Duration::ZERO).await;
        let channel = build(&config(&down.url), &reqwest::Client::new()).unwrap();
        assert!(matches!(
            channel.send(&fake::message()).await,
            Err(NotifyError::Unavailable { status: 503, .. })
        ));
        let slow = fake::serve(200, "", Duration::from_secs(5)).await;
        let channel = super::super::build_with_timeout(
            &config(&slow.url),
            &reqwest::Client::new(),
            Duration::from_millis(150),
        )
        .unwrap();
        assert_eq!(
            channel.send(&fake::message()).await,
            Err(NotifyError::Timeout)
        );
    }
}
