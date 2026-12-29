// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Core HTTP plumbing and the typed endpoint wrappers.

use crate::ClientError;
use ferrosky_proto::{
    ConnectRequest, DeviceDescriptorDto, DeviceKindDto, DevicesSummaryDto, Job, Page, Problem,
    SystemInfo,
};
use reqwest::{Method, RequestBuilder, Response, Url};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde::{Serialize, de::DeserializeOwned};
use std::sync::Arc;
use std::time::Duration;

/// The answer of [`Client::outcome`].
#[derive(Clone, Debug)]
pub struct RawOutcome {
    /// HTTP status.
    pub status: u16,
    /// `Content-Type` without parameters.
    pub content_type: Option<String>,
    /// `Location` header, when the daemon sent one.
    pub location: Option<String>,
    /// The body.
    pub body: bytes::Bytes,
}

/// Connection settings.
#[derive(Clone, Debug)]
pub struct ClientConfig {
    /// Daemon root, e.g. `http://host:7420` (`/api/v1` is appended).
    pub base_url: Url,
    /// Bearer token, when the daemon requires one.
    pub token: Option<String>,
    /// Per-request timeout; server-side waits add their own duration.
    pub timeout: Duration,
}

impl ClientConfig {
    /// Config for `base_url` with no token and a 30 s timeout.
    #[must_use]
    pub fn new(base_url: Url) -> Self {
        Self {
            base_url,
            token: None,
            timeout: Duration::from_secs(30),
        }
    }

    /// Set the bearer token.
    #[must_use]
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }
}

pub(crate) struct Inner {
    pub(crate) http: reqwest::Client,
    pub(crate) base: Url,
    pub(crate) token: Option<String>,
    pub(crate) timeout: Duration,
    pub(crate) websocket_tls: Option<Arc<rustls::ClientConfig>>,
}

/// Handle to a Ferrosky daemon. Cheap to clone.
#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<Inner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.inner.base.as_str())
            .finish_non_exhaustive()
    }
}

/// `Prefer` header value for a wait of `d` (1..=60 s), or `None` for a zero wait.
pub(crate) fn prefer_wait(d: Duration) -> Option<String> {
    if d.is_zero() {
        return None;
    }
    let secs = d.as_secs_f64().ceil().clamp(1.0, 60.0);
    Some(format!("wait={secs}"))
}

/// TLS for `WebSocket` connections, with the certificate check that `reqwest` uses for HTTPS.
fn websocket_tls(
    roots: Vec<CertificateDer<'static>>,
) -> Result<rustls::ClientConfig, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier =
        rustls_platform_verifier::Verifier::new_with_extra_roots(roots, provider.clone())?;
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

impl Client {
    /// The daemon root URL used for HTTP requests.
    #[must_use]
    pub fn base_url(&self) -> &Url {
        &self.inner.base
    }

    /// Build a client. No network traffic happens here.
    pub fn new(cfg: ClientConfig) -> Result<Self, ClientError> {
        Self::with_http_builder(cfg, reqwest::Client::builder())
    }

    /// Build a client with custom HTTP transport options such as proxy policy.
    ///
    /// The configured Ferrosky timeout takes precedence over the builder's connect timeout.
    pub fn with_http_builder(
        cfg: ClientConfig,
        builder: reqwest::ClientBuilder,
    ) -> Result<Self, ClientError> {
        Self::build(cfg, builder, Vec::new())
    }

    /// Build a client that trusts additional PEM-encoded CA certificates for HTTPS and WSS,
    /// besides those of the operating system.
    pub fn with_tls_root_certificates(
        cfg: ClientConfig,
        mut builder: reqwest::ClientBuilder,
        pem: &[u8],
    ) -> Result<Self, ClientError> {
        let roots = CertificateDer::pem_slice_iter(pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| ClientError::Decode(format!("invalid PEM certificate: {e}")))?;
        if roots.is_empty() {
            return Err(ClientError::Decode("no CA certificates in PEM data".into()));
        }
        for root in &roots {
            builder = builder.tls_certs_merge([reqwest::Certificate::from_der(root)?]);
        }
        Self::build(cfg, builder, roots)
    }

    fn build(
        cfg: ClientConfig,
        builder: reqwest::ClientBuilder,
        roots: Vec<CertificateDer<'static>>,
    ) -> Result<Self, ClientError> {
        if !matches!(cfg.base_url.scheme(), "http" | "https") {
            return Err(ClientError::InvalidUrl(format!(
                "unsupported scheme {}",
                cfg.base_url.scheme()
            )));
        }
        let websocket_tls = if cfg.base_url.scheme() == "https" {
            Some(Arc::new(websocket_tls(roots).map_err(|e| {
                ClientError::Decode(format!("invalid TLS configuration: {e}"))
            })?))
        } else {
            None
        };
        let http = builder.connect_timeout(cfg.timeout).build()?;
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                base: cfg.base_url,
                token: cfg.token,
                timeout: cfg.timeout,
                websocket_tls,
            }),
        })
    }

    pub(crate) fn url(&self, path: &str) -> Result<Url, ClientError> {
        let s = format!(
            "{}/api/v1{path}",
            self.inner.base.as_str().trim_end_matches('/')
        );
        Url::parse(&s).map_err(|e| ClientError::InvalidUrl(format!("{s}: {e}")))
    }

    /// Request builder with auth; `timeout` is `None` for streaming bodies.
    pub(crate) fn req(
        &self,
        method: Method,
        path: &str,
        timeout: Option<Duration>,
    ) -> Result<RequestBuilder, ClientError> {
        let mut rb = self.inner.http.request(method, self.url(path)?);
        if let Some(t) = &self.inner.token {
            rb = rb.bearer_auth(t);
        }
        if let Some(t) = timeout {
            rb = rb.timeout(t);
        }
        Ok(rb)
    }

    pub(crate) async fn send(&self, rb: RequestBuilder) -> Result<Response, ClientError> {
        let resp = rb.send().await?;
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status().as_u16();
        let body = resp.bytes().await.unwrap_or_default();
        Err(match serde_json::from_slice::<Problem>(&body) {
            Ok(p) => ClientError::Problem(p),
            Err(_) => ClientError::Status {
                status,
                body: String::from_utf8_lossy(&body).chars().take(512).collect(),
            },
        })
    }

    pub(crate) async fn decode<T: DeserializeOwned>(resp: Response) -> Result<T, ClientError> {
        let body = resp.bytes().await?;
        serde_json::from_slice(&body).map_err(|e| ClientError::Decode(e.to_string()))
    }

    /// `GET path` decoded as JSON.
    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        let rb = self.req(Method::GET, path, Some(self.inner.timeout))?;
        Self::decode(self.send(rb).await?).await
    }

    /// Send `body` with `method` to `path` and decode the JSON answer.
    pub async fn send_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        let rb = self.req(method, path, Some(self.inner.timeout))?.json(body);
        Self::decode(self.send(rb).await?).await
    }

    /// Send a request whose answer has no body.
    pub(crate) async fn command<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: &B,
    ) -> Result<(), ClientError> {
        let rb = self.req(method, path, Some(self.inner.timeout))?.json(body);
        self.send(rb).await.map(drop)
    }

    /// Send any request of the API and return the successful response unread.
    ///
    /// `path` is relative to `/api/v1` and already encoded, `body` carries its media type.
    /// Meant for generic callers such as the CLI; there is no overall timeout, because the
    /// answer may be a large file.
    pub async fn raw(
        &self,
        method: Method,
        path: &str,
        headers: &[(String, String)],
        body: Option<(&str, bytes::Bytes)>,
    ) -> Result<Response, ClientError> {
        let mut rb = self.req(method, path, None)?;
        for (name, value) in headers {
            rb = rb.header(name, value);
        }
        if let Some((media, bytes)) = body {
            rb = rb.header(reqwest::header::CONTENT_TYPE, media).body(bytes);
        }
        self.send(rb).await
    }

    /// Send any request of the API and return the answer whatever its status.
    ///
    /// Unlike [`Client::raw`], an error status is not an `Err`: the caller gets the status, the
    /// media type and the body, for a gateway such as the MCP bridge that relays problems as they
    /// are. Only a transport failure is an error. `path` is relative to `/api/v1` and already
    /// encoded; a request waits at most `timeout`.
    pub async fn outcome(
        &self,
        method: Method,
        path: &str,
        headers: &[(String, String)],
        body: Option<(&str, bytes::Bytes)>,
        timeout: Duration,
    ) -> Result<RawOutcome, ClientError> {
        let mut rb = self.req(method, path, Some(timeout))?;
        for (name, value) in headers {
            rb = rb.header(name, value);
        }
        if let Some((media, bytes)) = body {
            rb = rb.header(reqwest::header::CONTENT_TYPE, media).body(bytes);
        }
        let response = rb.send().await?;
        let status = response.status().as_u16();
        let text = |name: reqwest::header::HeaderName| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let content_type = text(reqwest::header::CONTENT_TYPE)
            .map(|ct| ct.split(';').next().unwrap_or_default().trim().to_owned());
        let location = text(reqwest::header::LOCATION);
        let body = response.bytes().await?;
        Ok(RawOutcome {
            status,
            content_type,
            location,
            body,
        })
    }

    /// `GET /system/info`.
    pub async fn system_info(&self) -> Result<SystemInfo, ClientError> {
        self.get_json("/system/info").await
    }

    /// `GET /devices`: summary of all device slots.
    pub async fn devices(&self) -> Result<DevicesSummaryDto, ClientError> {
        self.get_json("/devices").await
    }

    /// `GET /devices/{kind}` decoded as `S` (e.g. `CameraStateDto`).
    pub async fn device_state<S: DeserializeOwned>(
        &self,
        kind: DeviceKindDto,
    ) -> Result<S, ClientError> {
        self.get_json(&format!("/devices/{}", kind.path())).await
    }

    /// `GET /devices/{kind}/available`.
    pub async fn available(
        &self,
        kind: DeviceKindDto,
    ) -> Result<Page<DeviceDescriptorDto>, ClientError> {
        self.get_json(&format!("/devices/{}/available", kind.path()))
            .await
    }

    /// `POST /devices/{kind}/rescan`.
    pub async fn rescan(
        &self,
        kind: DeviceKindDto,
    ) -> Result<Page<DeviceDescriptorDto>, ClientError> {
        let rb = self.req(
            Method::POST,
            &format!("/devices/{}/rescan", kind.path()),
            Some(self.inner.timeout + Duration::from_secs(5)),
        )?;
        Self::decode(self.send(rb).await?).await
    }

    /// `PUT /devices/{kind}/connection` (202 job `device.connect`).
    pub async fn connect(
        &self,
        kind: DeviceKindDto,
        device_id: Option<&str>,
    ) -> Result<Job, ClientError> {
        let body = ConnectRequest {
            device_id: device_id.map(str::to_owned),
        };
        self.job_request(
            Method::PUT,
            &format!("/devices/{}/connection", kind.path()),
            &body,
            None,
        )
        .await
    }

    /// `DELETE /devices/{kind}/connection`; returns the new device state.
    pub async fn disconnect(&self, kind: DeviceKindDto) -> Result<serde_json::Value, ClientError> {
        let rb = self.req(
            Method::DELETE,
            &format!("/devices/{}/connection", kind.path()),
            Some(self.inner.timeout + Duration::from_secs(10)),
        )?;
        Self::decode(self.send(rb).await?).await
    }
}
