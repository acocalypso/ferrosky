// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Alpaca Management API and cancellable device requests.

use ferrosky_ascom_model::{AscomError, DeviceType};
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::Mutex;
use reqwest::{Method, RequestBuilder, Response, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

const JSON_LIMIT: usize = 4 * 1024 * 1024;
/// Values read from one server at the same time. Small servers inside devices reset connections
/// when more arrive at once. Commands do not wait for a turn.
const PARALLEL_READS: usize = 2;
/// Least time for an image and for a command that a driver may carry out before it answers. The
/// ASCOM client library waits as long for them.
const LONG_TIMEOUT: Duration = Duration::from_secs(100);

/// An Alpaca server URL, discovered on the network or explicitly configured.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Endpoint(Url);

impl Endpoint {
    /// Validate an HTTP or HTTPS server base URL without credentials or a query string.
    pub fn new(mut url: Url) -> DeviceResult<Self> {
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(DeviceError::invalid("invalid Alpaca server URL"));
        }
        if !url.path().ends_with('/') {
            url.path_segments_mut()
                .map_err(|()| DeviceError::invalid("invalid Alpaca server path"))?
                .push("");
        }
        Ok(Self(url))
    }

    /// Convert a UDP discovery result to the server's HTTP base URL.
    pub fn from_socket(addr: SocketAddr) -> DeviceResult<Self> {
        Self::parse(&format!("http://{addr}"))
    }

    /// Parse a manually configured URL for Alpaca Direct.
    pub fn parse(input: &str) -> DeviceResult<Self> {
        let url = Url::parse(input).map_err(|error| {
            DeviceError::invalid("invalid Alpaca server URL").with_source(error)
        })?;
        Self::new(url)
    }

    /// Normalized server base URL.
    #[must_use]
    pub fn url(&self) -> &Url {
        &self.0
    }

    fn join(&self, path: &str) -> DeviceResult<Url> {
        self.0.join(path).map_err(|error| {
            DeviceError::new(ErrorKind::Internal, "failed to construct Alpaca URL")
                .with_source(error)
        })
    }
}

/// A device listed by Alpaca management.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConfiguredDevice {
    /// Server-reported display name.
    #[serde(rename = "DeviceName")]
    pub name: String,
    /// Server-reported ASCOM class name.
    #[serde(rename = "DeviceType")]
    pub type_name: String,
    /// Device number within its class.
    #[serde(rename = "DeviceNumber")]
    pub number: u32,
    /// Stable server-reported identifier, when supplied.
    #[serde(rename = "UniqueID", alias = "UniqueId", default)]
    pub unique_id: Option<String>,
}

impl ConfiguredDevice {
    /// Known ASCOM class for the reported name.
    #[must_use]
    pub fn device_type(&self) -> Option<DeviceType> {
        DeviceType::from_name(&self.type_name)
    }
}

/// Address of one numbered device on a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceAddress {
    /// Physical server endpoint.
    pub endpoint: Endpoint,
    /// ASCOM class.
    pub device_type: DeviceType,
    /// Device number within its class.
    pub number: u32,
}

impl DeviceAddress {
    /// The device that a configured address names as `<server>/api/v1/<class>/<number>`, or
    /// `None` for the address of a whole server.
    #[must_use]
    pub fn from_endpoint(endpoint: &Endpoint) -> Option<Self> {
        let mut path: Vec<_> = endpoint
            .url()
            .path_segments()?
            .filter(|segment| !segment.is_empty())
            .collect();
        let number = path.pop()?.parse().ok()?;
        let class = path.pop()?;
        let device_type = DeviceType::ALL
            .into_iter()
            .find(|device| device.alpaca_path().eq_ignore_ascii_case(class))?;
        if path.pop() != Some("v1") || path.pop() != Some("api") {
            return None;
        }
        let mut server = endpoint.url().clone();
        server.set_path(&path.join("/"));
        Some(Self {
            endpoint: Endpoint::new(server).ok()?,
            device_type,
            number,
        })
    }

    fn url(&self, member: &str) -> DeviceResult<Url> {
        if member.is_empty() || !member.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err(DeviceError::invalid("invalid Alpaca device member"));
        }
        self.endpoint.join(&format!(
            "api/v1/{}/{}/{member}",
            self.device_type.alpaca_path(),
            self.number
        ))
    }
}

#[derive(Deserialize)]
struct Envelope<'a> {
    /// Always present in device answers. The schema of the management answers does not have it.
    #[serde(rename = "ErrorNumber", default)]
    error_number: Option<i32>,
    #[serde(rename = "ErrorMessage", default)]
    error_message: String,
    #[serde(rename = "ClientTransactionID", alias = "ClientTransactionId", default)]
    client_transaction_id: Option<u32>,
    #[serde(rename = "Value", default, borrow)]
    value: Option<&'a RawValue>,
}

struct Inner {
    http: reqwest::Client,
    long_timeout: Duration,
    client_id: u32,
    transaction_id: AtomicU32,
    turns: Mutex<HashMap<Endpoint, Arc<Semaphore>>>,
}

/// Reusable HTTP pool and transaction ID sequence shared by Alpaca devices.
#[derive(Clone)]
pub struct AlpacaClient(Arc<Inner>);

impl AlpacaClient {
    /// Create a direct-network client with explicit connect and request deadlines. Images and
    /// commands that a driver may finish before it answers get at least 100 seconds.
    pub fn new(
        client_id: u32,
        connect_timeout: Duration,
        request_timeout: Duration,
    ) -> DeviceResult<Self> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(connect_timeout)
            .timeout(request_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(http_error)?;
        Ok(Self(Arc::new(Inner {
            http,
            long_timeout: request_timeout.max(LONG_TIMEOUT),
            client_id,
            transaction_id: AtomicU32::new(1),
            turns: Mutex::default(),
        })))
    }

    /// List the devices configured at a discovered or explicit server.
    pub async fn configured_devices(
        &self,
        endpoint: &Endpoint,
        cancel: &CancellationToken,
    ) -> DeviceResult<Vec<ConfiguredDevice>> {
        let url = endpoint.join("management/v1/configureddevices")?;
        let response = self.0.http.get(url);
        json_response(send(response, cancel).await?, JSON_LIMIT, None, cancel).await
    }

    /// Read a typed Alpaca resource, supplying optional query parameters.
    pub async fn get<T: DeserializeOwned + Send + 'static>(
        &self,
        device: &DeviceAddress,
        member: &str,
        params: &[(&str, &str)],
        cancel: &CancellationToken,
    ) -> DeviceResult<T> {
        let turns = self
            .0
            .turns
            .lock()
            .entry(device.endpoint.clone())
            .or_insert_with(|| Arc::new(Semaphore::new(PARALLEL_READS)))
            .clone();
        let _turn = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(DeviceError::cancelled()),
            // The semaphore is never closed.
            turn = turns.acquire() => turn.ok(),
        };
        let (request, tx) = self.device_request(Method::GET, device, member, params)?;
        json_response(send(request, cancel).await?, JSON_LIMIT, Some(tx), cancel).await
    }

    /// Invoke an Alpaca operation using URL-encoded form data.
    pub async fn put<T: DeserializeOwned + Send + 'static>(
        &self,
        device: &DeviceAddress,
        member: &str,
        params: &[(&str, &str)],
        cancel: &CancellationToken,
    ) -> DeviceResult<T> {
        let (request, tx) = self.device_request(Method::PUT, device, member, params)?;
        json_response(send(request, cancel).await?, JSON_LIMIT, Some(tx), cancel).await
    }

    /// Like [`Self::put`] for a command that may only be answered when it is done.
    pub(crate) async fn put_slow<T: DeserializeOwned + Send + 'static>(
        &self,
        device: &DeviceAddress,
        member: &str,
        params: &[(&str, &str)],
        cancel: &CancellationToken,
    ) -> DeviceResult<T> {
        let (request, tx) = self.device_request(Method::PUT, device, member, params)?;
        let request = request.timeout(self.0.long_timeout);
        json_response(send(request, cancel).await?, JSON_LIMIT, Some(tx), cancel).await
    }

    pub(crate) fn long_timeout(&self) -> Duration {
        self.0.long_timeout
    }

    pub(crate) fn device_request(
        &self,
        method: Method,
        device: &DeviceAddress,
        member: &str,
        params: &[(&str, &str)],
    ) -> DeviceResult<(RequestBuilder, u32)> {
        if params.iter().any(|(key, _)| {
            key.eq_ignore_ascii_case("ClientID") || key.eq_ignore_ascii_case("ClientTransactionID")
        }) {
            return Err(DeviceError::invalid(
                "Alpaca transaction parameters are assigned by the client",
            ));
        }
        let url = device.url(member)?;
        let tx = self.0.transaction_id.fetch_add(1, Ordering::Relaxed);
        let client = self.0.client_id.to_string();
        let transaction = tx.to_string();
        let mut fields = Vec::with_capacity(params.len() + 2);
        fields.extend_from_slice(params);
        fields.push(("ClientID", &client));
        fields.push(("ClientTransactionID", &transaction));
        let query = method == Method::GET;
        let request = self.0.http.request(method, url);
        Ok((
            if query {
                request.query(&fields)
            } else {
                request.form(&fields)
            },
            tx,
        ))
    }
}

pub(crate) async fn limited_body(
    mut response: Response,
    max_bytes: usize,
    cancel: &CancellationToken,
) -> DeviceResult<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = next_chunk(&mut response, cancel).await? {
        if chunk.len() > max_bytes.saturating_sub(body.len()) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "Alpaca response exceeds the size limit",
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn json_response<T: DeserializeOwned + Send + 'static>(
    response: Response,
    max_bytes: usize,
    tx: Option<u32>,
    cancel: &CancellationToken,
) -> DeviceResult<T> {
    let body = limited_body(response, max_bytes, cancel).await?;
    if body.len() < 64 * 1024 {
        return decode_json(&body, tx);
    }
    tokio::task::spawn_blocking(move || decode_json(&body, tx))
        .await
        .map_err(|error| {
            DeviceError::new(ErrorKind::Internal, "Alpaca JSON decoder panicked").with_source(error)
        })?
}

fn decode_json<T: DeserializeOwned>(bytes: &[u8], tx: Option<u32>) -> DeviceResult<T> {
    serde_json::from_str(json_value(bytes, tx)?).map_err(decode_error)
}

/// The `Value` of an answer. `tx` is the transaction ID of a device request and `None` for the
/// management API, whose answers may come without an error number.
pub(crate) fn json_value(bytes: &[u8], tx: Option<u32>) -> DeviceResult<&str> {
    let decoded: Envelope<'_> = serde_json::from_slice(bytes).map_err(decode_error)?;
    if let (Some(sent), Some(received)) = (tx, decoded.client_transaction_id)
        && sent != received
    {
        return Err(DeviceError::new(
            ErrorKind::Driver,
            "Alpaca response has a different transaction ID",
        ));
    }
    match decoded.error_number {
        Some(0) => {}
        Some(number) => return Err(AscomError::new(number, decoded.error_message).into()),
        None if tx.is_none() => {}
        None => {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "Alpaca response has no error number",
            ));
        }
    }
    Ok(decoded.value.map_or("null", RawValue::get))
}

pub(crate) async fn send(
    request: RequestBuilder,
    cancel: &CancellationToken,
) -> DeviceResult<Response> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(DeviceError::cancelled()),
        response = request.send() => response.and_then(Response::error_for_status).map_err(http_error),
    }
}

pub(crate) async fn next_chunk(
    response: &mut Response,
    cancel: &CancellationToken,
) -> DeviceResult<Option<bytes::Bytes>> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(DeviceError::cancelled()),
        chunk = response.chunk() => chunk.map_err(http_error),
    }
}

fn decode_error(error: serde_json::Error) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, "invalid Alpaca JSON response").with_source(error)
}

/// The server closed the connection without a (complete) answer. The request may have been carried
/// out. Small servers in devices do this under load.
pub(crate) fn lost_reply(error: &DeviceError) -> bool {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<reqwest::Error>())
        .is_some_and(|e| {
            !(e.is_timeout()
                || e.is_connect()
                || e.is_status()
                || e.is_builder()
                || e.is_redirect())
        })
}

/// The device does not have this member. Besides the ASCOM error "not implemented", a server may
/// answer with HTTP 400 (Alpaca API reference, section 2.5.2) or 404.
pub(crate) fn unsupported(error: &DeviceError) -> bool {
    error.kind == ErrorKind::NotSupported
        || std::error::Error::source(error)
            .and_then(|source| source.downcast_ref::<reqwest::Error>())
            .and_then(reqwest::Error::status)
            .is_some_and(|status| matches!(status, StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND))
}

fn http_error(error: reqwest::Error) -> DeviceError {
    let (kind, detail) = if error.is_timeout() {
        (ErrorKind::Timeout, "Alpaca request timed out")
    } else if error.is_connect() {
        (
            ErrorKind::Disconnected,
            "could not connect to Alpaca server",
        )
    } else {
        (ErrorKind::Driver, "Alpaca HTTP request failed")
    };
    DeviceError::new(kind, detail).with_source(error.without_url())
}
