// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Pushover: a form post to the message API, as multipart when a JPEG is attached.

use super::{Channel, execute};
use crate::message::clip;
use crate::multipart::Multipart;
use crate::{ChannelKind, Message, NotifyError, PushoverConfig, Severity};
use futures::future::BoxFuture;
use std::time::Duration;

pub(super) struct Pushover {
    config: PushoverConfig,
    http: reqwest::Client,
    timeout: Duration,
}

impl Pushover {
    pub(super) fn new(config: PushoverConfig, http: reqwest::Client, timeout: Duration) -> Self {
        Self {
            config,
            http,
            timeout,
        }
    }

    fn fields(&self, message: &Message) -> Vec<(&'static str, String)> {
        let mut fields = vec![
            ("token", self.config.app_token.expose().to_owned()),
            ("user", self.config.user_key.expose().to_owned()),
            ("title", clip(&message.title, 250)),
            ("message", clip(&message.body, 1024)),
            (
                "priority",
                match message.severity {
                    Severity::Info | Severity::Warning => "0",
                    Severity::Error => "1",
                }
                .to_owned(),
            ),
            ("timestamp", message.at.as_second().to_string()),
        ];
        if let Some(device) = self
            .config
            .device
            .as_deref()
            .filter(|d| !d.trim().is_empty())
        {
            fields.push(("device", device.trim().to_owned()));
        }
        fields
    }
}

impl Channel for Pushover {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Pushover
    }

    fn send<'a>(&'a self, message: &'a Message) -> BoxFuture<'a, Result<(), NotifyError>> {
        Box::pin(async move {
            let url = self.config.api_url.trim();
            let fields = self.fields(message);
            let request = match &message.image {
                Some(jpeg) => {
                    let mut form = Multipart::new();
                    for (name, value) in &fields {
                        form = form.text(name, value);
                    }
                    let (content_type, body) = form
                        .file("attachment", "ferrosky.jpg", "image/jpeg", jpeg)
                        .finish();
                    self.http
                        .post(url)
                        .header(reqwest::header::CONTENT_TYPE, content_type)
                        .body(body)
                }
                None => self.http.post(url).form(&fields),
            };
            let body = execute(request, self.timeout).await?;
            // Pushover answers `{"status":1}` on success.
            if body.contains("\"status\":0") {
                return Err(NotifyError::Rejected {
                    status: 200,
                    detail: "the service did not accept the message".into(),
                });
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{build, fake};
    use crate::{ChannelConfig, NotifyError, PushoverConfig, Secret};
    use std::time::Duration;

    fn config(url: &str) -> ChannelConfig {
        ChannelConfig::Pushover(PushoverConfig {
            api_url: format!("{url}/1/messages.json"),
            app_token: Secret::new("app-token-xyz"),
            user_key: Secret::new("user-key-abc"),
            device: Some("phone".into()),
        })
    }

    #[tokio::test]
    async fn posts_a_form() {
        let server = fake::serve(200, "{\"status\":1}", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        channel.send(&fake::message()).await.unwrap();
        let seen = server.only();
        assert_eq!(seen.path, "/1/messages.json");
        assert_eq!(
            seen.headers["content-type"],
            "application/x-www-form-urlencoded"
        );
        let body = String::from_utf8_lossy(&seen.body).into_owned();
        for expected in [
            "token=app-token-xyz",
            "user=user-key-abc",
            "priority=1",
            "device=phone",
            "title=Sequence+failed",
        ] {
            assert!(body.contains(expected), "{expected} in {body}");
        }
    }

    #[tokio::test]
    async fn sends_the_jpeg_as_attachment() {
        let server = fake::serve(200, "{\"status\":1}", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        let message =
            fake::message().with_image(bytes::Bytes::from_static(&[0xFF, 0xD8, 0xFF, 0xD9]));
        channel.send(&message).await.unwrap();
        let seen = server.only();
        let content_type = seen.headers["content-type"].to_str().unwrap();
        assert!(content_type.starts_with("multipart/form-data; boundary="));
        let text = String::from_utf8_lossy(&seen.body).into_owned();
        assert!(text.contains("name=\"attachment\"; filename=\"ferrosky.jpg\""));
        assert!(text.contains("name=\"token\"\r\n\r\napp-token-xyz"));
    }

    #[tokio::test]
    async fn status_zero_and_http_errors_are_typed() {
        let rejected = fake::serve(
            200,
            "{\"status\":0,\"errors\":[\"user invalid\"]}",
            Duration::ZERO,
        )
        .await;
        let channel = build(&config(&rejected.url), &reqwest::Client::new()).unwrap();
        assert!(matches!(
            channel.send(&fake::message()).await,
            Err(NotifyError::Rejected { .. })
        ));
        let bad = fake::serve(400, "{\"status\":0}", Duration::ZERO).await;
        let channel = build(&config(&bad.url), &reqwest::Client::new()).unwrap();
        assert!(matches!(
            channel.send(&fake::message()).await,
            Err(NotifyError::Rejected { status: 400, .. })
        ));
    }
}
