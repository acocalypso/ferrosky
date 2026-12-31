// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The [`Channel`] trait with one implementation per service.

mod discord;
mod email;
mod ntfy;
mod pushover;
mod webhook;

use crate::{ChannelConfig, ChannelKind, Message, NotifyError};
use futures::future::BoxFuture;
use std::sync::Arc;
use std::time::Duration;

/// How long one request may take.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// A destination for notifications.
pub trait Channel: Send + Sync {
    /// The kind of service.
    fn kind(&self) -> ChannelKind;

    /// Send one message. One call is one attempt; the caller decides about retries.
    fn send<'a>(&'a self, message: &'a Message) -> BoxFuture<'a, Result<(), NotifyError>>;
}

/// Build a channel that sends through `http`, with the [`DEFAULT_TIMEOUT`].
///
/// # Errors
/// [`NotifyError::Invalid`] when the configuration fails validation.
pub fn build(
    config: &ChannelConfig,
    http: &reqwest::Client,
) -> Result<Arc<dyn Channel>, NotifyError> {
    build_with_timeout(config, http, DEFAULT_TIMEOUT)
}

/// Like [`build`] with an explicit per-request timeout.
///
/// # Errors
/// [`NotifyError::Invalid`] when the configuration fails validation.
pub fn build_with_timeout(
    config: &ChannelConfig,
    http: &reqwest::Client,
    timeout: Duration,
) -> Result<Arc<dyn Channel>, NotifyError> {
    if let Some(first) = config.validate().into_iter().next() {
        return Err(NotifyError::Invalid(format!(
            "{}: {}",
            first.pointer, first.message
        )));
    }
    let http = http.clone();
    Ok(match config {
        ChannelConfig::Ntfy(c) => Arc::new(ntfy::Ntfy::new(c.clone(), http, timeout)),
        ChannelConfig::Pushover(c) => Arc::new(pushover::Pushover::new(c.clone(), http, timeout)),
        ChannelConfig::Discord(c) => Arc::new(discord::Discord::new(c.clone(), http, timeout)),
        ChannelConfig::Webhook(c) => Arc::new(webhook::Webhook::new(c.clone(), http, timeout)),
        ChannelConfig::Email(c) => Arc::new(email::Email::new(c, timeout)?),
    })
}

/// `User-Agent` of every request.
const USER_AGENT: &str = concat!("Ferrosky/", env!("CARGO_PKG_VERSION"));

/// Send a prepared request and map the answer. Returns the body text of a success.
async fn execute(
    request: reqwest::RequestBuilder,
    timeout: Duration,
) -> Result<String, NotifyError> {
    let response = request
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .timeout(timeout)
        .send()
        .await
        .map_err(NotifyError::from_transport)?;
    let status = response.status();
    let body = response.text().await.map_err(NotifyError::from_transport)?;
    if status.is_success() {
        Ok(body)
    } else {
        Err(NotifyError::from_status(status.as_u16(), &body))
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A recording HTTP server on `127.0.0.1:0`.

    use axum::{
        Router,
        body::Bytes,
        extract::State,
        http::{HeaderMap, Method, StatusCode, Uri},
        routing::any,
    };
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// One received request.
    #[derive(Clone, Debug)]
    pub struct Seen {
        pub method: Method,
        pub path: String,
        pub query: String,
        pub headers: HeaderMap,
        pub body: Bytes,
    }

    #[derive(Clone)]
    struct Shared {
        seen: Arc<Mutex<Vec<Seen>>>,
        status: StatusCode,
        reply: &'static str,
        delay: Duration,
    }

    pub struct Fake {
        pub url: String,
        pub seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl Fake {
        pub fn only(&self) -> Seen {
            let seen = self.seen.lock().unwrap();
            assert_eq!(seen.len(), 1, "{seen:?}");
            seen[0].clone()
        }
    }

    async fn record(
        State(shared): State<Shared>,
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        body: Bytes,
    ) -> (StatusCode, &'static str) {
        shared.seen.lock().unwrap().push(Seen {
            method,
            path: uri.path().to_owned(),
            query: uri.query().unwrap_or_default().to_owned(),
            headers,
            body,
        });
        if !shared.delay.is_zero() {
            tokio::time::sleep(shared.delay).await;
        }
        (shared.status, shared.reply)
    }

    pub async fn serve(status: u16, reply: &'static str, delay: Duration) -> Fake {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let shared = Shared {
            seen: seen.clone(),
            status: StatusCode::from_u16(status).unwrap(),
            reply,
            delay,
        };
        let app = Router::new().fallback(any(record)).with_state(shared);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Fake { url, seen }
    }

    pub fn message() -> crate::Message {
        crate::Message::new(
            "Sequence failed",
            "Capture failed: Größe\nsecond line",
            crate::Severity::Error,
            "sequenceFailed",
            "2026-12-21T01:02:03Z".parse().unwrap(),
        )
    }
}
