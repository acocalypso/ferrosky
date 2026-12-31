// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Discord: a webhook post with one embed; the JPEG goes in as a file the embed shows.

use super::{Channel, execute};
use crate::message::clip;
use crate::multipart::Multipart;
use crate::{ChannelKind, DiscordConfig, Message, NotifyError, Severity};
use futures::future::BoxFuture;
use serde_json::json;
use std::time::Duration;

/// Files of one webhook request: Discord allows 10 MB, a little less leaves room for the rest.
const FILES_MAX: usize = 9 * 1024 * 1024;

pub(super) struct Discord {
    config: DiscordConfig,
    http: reqwest::Client,
    timeout: Duration,
}

impl Discord {
    pub(super) fn new(config: DiscordConfig, http: reqwest::Client, timeout: Duration) -> Self {
        Self {
            config,
            http,
            timeout,
        }
    }
}

fn colour(severity: Severity) -> u32 {
    match severity {
        Severity::Info => 0x0033_99FF,
        Severity::Warning => 0x00F5_A623,
        Severity::Error => 0x00D0_2020,
    }
}

impl Channel for Discord {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Discord
    }

    fn send<'a>(&'a self, message: &'a Message) -> BoxFuture<'a, Result<(), NotifyError>> {
        Box::pin(async move {
            let mut embed = json!({
                "title": clip(&message.title, 256),
                "description": clip(&message.body, 4000),
                "color": colour(message.severity),
                "timestamp": message.at.to_string(),
                "footer": {"text": format!("Ferrosky · {}", message.topic)},
            });
            let url = self.config.webhook_url.expose().trim();
            // Discord refuses a request above its file limit: then the file stays out.
            let image_len = message.image.as_ref().map_or(0, bytes::Bytes::len);
            let attachment = message
                .attachment
                .as_ref()
                .filter(|file| file.data.len() + image_len <= FILES_MAX);
            let request = if message.image.is_some() || attachment.is_some() {
                if message.image.is_some() {
                    embed["image"] = json!({"url": "attachment://ferrosky.jpg"});
                }
                let payload = json!({"username": "Ferrosky", "embeds": [embed]}).to_string();
                let mut form = Multipart::new().text("payload_json", &payload);
                if let Some(jpeg) = &message.image {
                    form = form.file("files[0]", "ferrosky.jpg", "image/jpeg", jpeg);
                }
                if let Some(file) = attachment {
                    form = form.file("files[1]", &file.name, file.content_type, &file.data);
                }
                let (content_type, body) = form.finish();
                self.http
                    .post(url)
                    .header(reqwest::header::CONTENT_TYPE, content_type)
                    .body(body)
            } else {
                let payload = json!({"username": "Ferrosky", "embeds": [embed]});
                self.http
                    .post(url)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(payload.to_string())
            };
            execute(request, self.timeout).await.map(|_| ())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{build, fake};
    use crate::{ChannelConfig, DiscordConfig, NotifyError, Secret};
    use std::time::Duration;

    fn config(url: &str) -> ChannelConfig {
        ChannelConfig::Discord(DiscordConfig {
            webhook_url: Secret::new(format!("{url}/api/webhooks/1/SECRET-TOKEN")),
        })
    }

    #[tokio::test]
    async fn posts_an_embed() {
        let server = fake::serve(204, "", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        channel.send(&fake::message()).await.unwrap();
        let seen = server.only();
        assert_eq!(seen.path, "/api/webhooks/1/SECRET-TOKEN");
        assert_eq!(seen.headers["content-type"], "application/json");
        let body: serde_json::Value = serde_json::from_slice(&seen.body).unwrap();
        assert_eq!(body["embeds"][0]["title"], "Sequence failed");
        assert_eq!(body["embeds"][0]["color"], 0x00D0_2020);
        assert_eq!(body["embeds"][0]["timestamp"], "2026-12-21T01:02:03Z");
    }

    #[tokio::test]
    async fn uploads_the_jpeg_and_references_it() {
        let server = fake::serve(200, "", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        let message = fake::message().with_image(bytes::Bytes::from_static(&[0xFF, 0xD8]));
        channel.send(&message).await.unwrap();
        let text = String::from_utf8_lossy(&server.only().body).into_owned();
        assert!(text.contains("name=\"payload_json\""));
        assert!(text.contains("attachment://ferrosky.jpg"));
        assert!(text.contains("name=\"files[0]\"; filename=\"ferrosky.jpg\""));
    }

    #[tokio::test]
    async fn a_report_page_goes_along_as_a_second_file() {
        let server = fake::serve(200, "", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        let mut message = fake::message().with_image(bytes::Bytes::from_static(&[0xFF, 0xD8]));
        message.attachment = Some(crate::Attachment {
            name: "night.html".into(),
            content_type: "text/html",
            data: bytes::Bytes::from_static(b"<html></html>"),
        });
        channel.send(&message).await.unwrap();
        let text = String::from_utf8_lossy(&server.only().body).into_owned();
        assert!(text.contains("name=\"files[1]\"; filename=\"night.html\""));
        assert!(text.contains("<html></html>"));
    }

    #[tokio::test]
    async fn errors_never_contain_the_webhook_token() {
        let server = fake::serve(404, "Unknown Webhook", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        let error = channel.send(&fake::message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Rejected { status: 404, .. }));
        assert!(!error.to_string().contains("SECRET-TOKEN"));
        // A refused connection: the transport error must not echo the URL either.
        let closed = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", listener.local_addr().unwrap())
        };
        let channel = build(&config(&closed), &reqwest::Client::new()).unwrap();
        let error = channel.send(&fake::message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Connect(_)), "{error:?}");
        assert!(!error.to_string().contains("SECRET-TOKEN"), "{error}");
    }
}
