// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The REST and WebSocket API of the daemon that started the plugin.

use crate::tolerant;
use ferrosky_proto::{ClientMsg, EventFrame, Job, JobState, Problem, ServerControl, SubscribeMsg};
use futures::{SinkExt, StreamExt};
use reqwest::Method;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

/// Longest time a request may take.
const TIMEOUT: Duration = Duration::from_secs(90);
/// The daemon holds a request for a running job this long.
const JOB_WAIT: &str = "wait=30";
/// Pause before the event stream connects again.
const RECONNECT: Duration = Duration::from_secs(1);

/// Why a call of the API failed.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// The daemon refused; the problem says why.
    #[error("{}", .0.detail.as_deref().unwrap_or(&.0.title))]
    Refused(Box<Problem>),
    /// The daemon answered with an error that is not a problem document.
    #[error("Ferrosky answered with status {0}")]
    Status(u16),
    /// The job did not succeed.
    #[error("{}", job_text(.0))]
    Job(Box<Job>),
    /// The request did not get through.
    #[error("cannot reach Ferrosky: {0}")]
    Http(#[from] reqwest::Error),
    /// The event stream did not get through.
    #[error("cannot follow the events of Ferrosky: {0}")]
    Socket(#[from] Box<tungstenite::Error>),
    /// The answer has another form than expected.
    #[error("unexpected answer: {0}")]
    Decode(#[from] serde_json::Error),
    /// The certificate of the daemon cannot be used.
    #[error("certificate of Ferrosky: {0}")]
    Certificate(String),
}

fn job_text(job: &Job) -> String {
    match &job.error {
        Some(problem) => problem.detail.as_ref().unwrap_or(&problem.title).clone(),
        None => format!("{} was cancelled", job.kind),
    }
}

/// The API with the rights the user granted to the plugin. Cloning is cheap.
///
/// Paths start below `/api/v1`, for example `/camera`. The `OpenAPI` document at
/// `/api/v1/openapi.json` of a running Ferrosky lists them all; answers can be read as
/// [`Value`], a type of [`crate::proto`] or one of the plugin.
#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    base: String,
    token: String,
    tls: Option<Arc<rustls::ClientConfig>>,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Api {
    /// `certificate` is the file with the certificate the daemon uses for HTTPS.
    pub(crate) fn new(
        url: &str,
        token: String,
        certificate: Option<&Path>,
    ) -> Result<Self, ApiError> {
        let tls = certificate.map(pinned).transpose()?.map(Arc::new);
        // The daemon is on this computer: no proxy.
        let mut http = reqwest::Client::builder().no_proxy().timeout(TIMEOUT);
        if let Some(tls) = &tls {
            http = http.tls_backend_preconfigured(tls.as_ref().clone());
        }
        Ok(Self {
            http: http.build()?,
            base: format!("{}/api/v1", url.trim_end_matches('/')),
            token,
            tls,
        })
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        wait: bool,
    ) -> Result<Vec<u8>, ApiError> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token);
        if wait {
            request = request.header("Prefer", JOB_WAIT);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let answer = request.send().await?;
        let status = answer.status();
        let bytes = answer.bytes().await?.to_vec();
        if status.is_success() {
            return Ok(bytes);
        }
        Err(match tolerant::from_slice(&bytes) {
            Ok(problem) => ApiError::Refused(Box::new(problem)),
            Err(_) => ApiError::Status(status.as_u16()),
        })
    }

    async fn json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T, ApiError> {
        let bytes = self.call(method, path, body, false).await?;
        // `204` has no body: `null` fits `Value` and `()`.
        let text: &[u8] = if bytes.is_empty() { b"null" } else { &bytes };
        Ok(tolerant::from_slice(text)?)
    }

    /// Read something.
    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        self.json(Method::GET, path, None).await
    }

    /// Read something that is not JSON, for example a preview picture.
    pub async fn bytes(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        self.call(Method::GET, path, None, false).await
    }

    /// Start or create something. Use [`Api::run`] for what makes a job.
    pub async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, ApiError> {
        let body = serde_json::to_value(body)?;
        self.json(Method::POST, path, Some(body)).await
    }

    /// Replace something.
    pub async fn put<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, ApiError> {
        let body = serde_json::to_value(body)?;
        self.json(Method::PUT, path, Some(body)).await
    }

    /// Change something.
    pub async fn patch<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, ApiError> {
        let body = serde_json::to_value(body)?;
        self.json(Method::PATCH, path, Some(body)).await
    }

    /// Delete something.
    pub async fn delete(&self, path: &str) -> Result<(), ApiError> {
        self.call(Method::DELETE, path, None, false).await.map(drop)
    }

    /// Start a job with `POST` and wait for its end. The job is not cancelled when the returned
    /// future is dropped; [`Api::cancel`] does that.
    ///
    /// # Errors
    /// Also [`ApiError::Job`] when the job failed or was cancelled.
    pub async fn run(&self, path: &str, body: &impl Serialize) -> Result<Job, ApiError> {
        let job: Job = self.post(path, body).await?;
        self.finish(&job).await
    }

    /// Wait for the end of a job.
    ///
    /// # Errors
    /// Also [`ApiError::Job`] when the job failed or was cancelled.
    pub async fn finish(&self, job: &Job) -> Result<Job, ApiError> {
        let path = format!("/jobs/{}", job.id);
        let mut job = job.clone();
        while !job.state.is_terminal() {
            job = tolerant::from_slice(&self.call(Method::GET, &path, None, true).await?)?;
        }
        if job.state == JobState::Succeeded {
            Ok(job)
        } else {
            Err(ApiError::Job(Box::new(job)))
        }
    }

    /// Cancel a job.
    pub async fn cancel(&self, job: &Job) -> Result<(), ApiError> {
        self.delete(&format!("/jobs/{}", job.id)).await
    }

    /// Follow events. A topic may end with `*`, for example `camera.*`.
    ///
    /// # Errors
    /// The daemon cannot be reached or does not accept the plugin.
    pub async fn events(&self, topics: &[&str]) -> Result<Events, ApiError> {
        let mut events = Events {
            api: self.clone(),
            topics: topics.iter().map(|&topic| topic.to_owned()).collect(),
            last: None,
            socket: None,
        };
        events.connect().await?;
        Ok(events)
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Events of the daemon.
pub struct Events {
    api: Api,
    topics: Vec<String>,
    last: Option<u64>,
    socket: Option<Socket>,
}

impl std::fmt::Debug for Events {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Events")
            .field("topics", &self.topics)
            .field("last", &self.last)
            .finish_non_exhaustive()
    }
}

impl Events {
    async fn connect(&mut self) -> Result<(), ApiError> {
        // `http` becomes `ws` and `https` becomes `wss`.
        let url = format!("ws{}/ws", self.api.base.trim_start_matches("http"));
        let mut request = url.into_client_request().map_err(Box::new)?;
        let headers = request.headers_mut();
        let token = format!("Bearer {}", self.api.token);
        let invalid = |error| {
            Box::new(tungstenite::Error::from(tungstenite::http::Error::from(
                error,
            )))
        };
        headers.insert("Authorization", token.parse().map_err(invalid)?);
        headers.insert(
            "Sec-WebSocket-Protocol",
            tungstenite::http::HeaderValue::from_static("ferrosky.v1"),
        );
        let tls = self.api.tls.clone().map(Connector::Rustls);
        let (mut socket, _) =
            tokio_tungstenite::connect_async_tls_with_config(request, None, false, tls)
                .await
                .map_err(Box::new)?;
        let subscribe = serde_json::to_string(&ClientMsg::Subscribe(SubscribeMsg {
            id: None,
            topics: self.topics.clone(),
            resume_after: self.last,
        }))?;
        socket
            .send(Message::text(subscribe))
            .await
            .map_err(Box::new)?;
        self.socket = Some(socket);
        Ok(())
    }

    /// The next event. After a broken connection the events in between follow, as far as the
    /// daemon still has them.
    pub async fn next(&mut self) -> EventFrame {
        loop {
            let Some(socket) = &mut self.socket else {
                if self.connect().await.is_err() {
                    tokio::time::sleep(RECONNECT).await;
                }
                continue;
            };
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(event) = tolerant::from_slice::<EventFrame>(text.as_bytes()) {
                        self.last = Some(event.seq);
                        return event;
                    }
                    if let Ok(ServerControl::Error(error)) = serde_json::from_str(&text) {
                        eprintln!("Ferrosky refused an event topic: {}", error.problem.title);
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => {
                    self.socket = None;
                    tokio::time::sleep(RECONNECT).await;
                }
                Some(Ok(_)) => {}
            }
        }
    }
}

/// TLS that accepts exactly the certificate of the daemon. It is often made for the name of the
/// computer or signed by itself, so the usual check against `127.0.0.1` would refuse it.
fn pinned(path: &Path) -> Result<rustls::ClientConfig, ApiError> {
    let failed = |error: String| ApiError::Certificate(format!("{}: {error}", path.display()));
    let certificate =
        CertificateDer::from_pem_file(path).map_err(|error| failed(error.to_string()))?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|error| failed(error.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned {
            certificate,
            provider,
        }))
        .with_no_client_auth();
    Ok(config)
}

#[derive(Debug)]
struct Pinned {
    certificate: CertificateDer<'static>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if *end_entity == self.certificate {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}
