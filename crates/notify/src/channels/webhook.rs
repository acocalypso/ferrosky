// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Generic webhook: one JSON document per message, the JPEG as base64.

use super::{Channel, execute};
use crate::{ChannelKind, Message, NotifyError, WebhookConfig};
use base64::Engine as _;
use futures::future::BoxFuture;
use serde_json::json;
use std::time::Duration;

pub(super) struct Webhook {
    config: WebhookConfig,
    http: reqwest::Client,
    timeout: Duration,
}

impl Webhook {
    pub(super) fn new(config: WebhookConfig, http: reqwest::Client, timeout: Duration) -> Self {
        Self {
            config,
            http,
            timeout,
        }
    }
}

impl Channel for Webhook {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Webhook
    }

    fn send<'a>(&'a self, message: &'a Message) -> BoxFuture<'a, Result<(), NotifyError>> {
        Box::pin(async move {
            let mut payload = json!({
                "source": "ferrosky",
                "title": message.title,
                "body": message.body,
                "severity": message.severity.as_str(),
                "topic": message.topic,
                "at": message.at.to_string(),
            });
            if let Some(jpeg) = &message.image {
                payload["imageJpegBase64"] =
                    json!(base64::engine::general_purpose::STANDARD.encode(jpeg));
            }
            let mut request = self
                .http
                .post(self.config.url.expose().trim())
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(payload.to_string());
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
    use crate::{ChannelConfig, NotifyError, Secret, WebhookConfig};
    use std::time::Duration;

    fn config(url: &str) -> ChannelConfig {
        ChannelConfig::Webhook(WebhookConfig {
            url: Secret::new(format!("{url}/hook?key=abc")),
            token: Some(Secret::new("bearer-1")),
        })
    }

    #[tokio::test]
    async fn posts_json_with_bearer_and_image() {
        let server = fake::serve(200, "ok", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        let message = fake::message().with_image(bytes::Bytes::from_static(&[1, 2, 3]));
        channel.send(&message).await.unwrap();
        let seen = server.only();
        assert_eq!(seen.path, "/hook");
        assert_eq!(seen.query, "key=abc");
        assert_eq!(seen.headers["authorization"], "Bearer bearer-1");
        let body: serde_json::Value = serde_json::from_slice(&seen.body).unwrap();
        assert_eq!(body["severity"], "error");
        assert_eq!(body["topic"], "sequenceFailed");
        assert_eq!(body["imageJpegBase64"], "AQID");
    }

    #[tokio::test]
    async fn rate_limit_is_retryable() {
        let server = fake::serve(429, "slow down", Duration::ZERO).await;
        let channel = build(&config(&server.url), &reqwest::Client::new()).unwrap();
        let error = channel.send(&fake::message()).await.unwrap_err();
        assert_eq!(error, NotifyError::RateLimited);
        assert!(error.is_retryable());
    }

    #[test]
    fn invalid_config_is_refused_by_build() {
        let bad = ChannelConfig::Webhook(WebhookConfig {
            url: Secret::new("not a url"),
            token: None,
        });
        assert!(matches!(
            build(&bad, &reqwest::Client::new()),
            Err(NotifyError::Invalid(_))
        ));
    }
}
