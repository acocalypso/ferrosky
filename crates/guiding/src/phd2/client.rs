// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PHD2Guider.cs

//! PHD2 event-server client (newline-delimited JSON-RPC over TCP `4400 + instance − 1`) and
//! [`Phd2Guider`], the PHD2 source of the [`crate::Guider`] trait.
//!
//! Port of PINS `PHD2Guider`: [`Phd2Client`] is the transport (`RunListener`, `SendMessage`,
//! `ProcessEvent` dispatch); [`Phd2Guider`] carries the guiding flows (`Connect`,
//! `StartGuiding`, `Dither`, `WaitForSettling`, `Pause`, `AutoSelectGuideStar`, `StopGuiding`,
//! `ClearCalibration`). NINA's mount/camera synchronisation and the stored algorithm settings
//! (`ApplyPhd2ProfileSettings`) are not part of M5: Ferrosky selects a PHD2 profile instead,
//! and the remaining getters and setters go through [`Phd2Client::rpc`].
//!
//! Connection loss is handled as PINS does: pending requests fail, the state drops to
//! `Disconnected` and an alert is broadcast; calling [`crate::Guider::connect`] again
//! reconnects.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::meta::RmsMeta;
use ferrosky_proto::phd2::Phd2ConnectionDto;
use futures::future::BoxFuture;
use jiff::Timestamp;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{broadcast, oneshot, watch};
use tokio::task::JoinHandle;

use super::app_state::Phd2AppState;
use super::events::{
    GuideStepEvent, Phd2Event, Phd2EventMessage, SettleDoneEvent, StarLostEvent, VersionEvent,
};
use super::launch::{self, Phd2Process};
use super::methods::{Phd2CalibrationData, Phd2Settle};
use super::profile::Phd2Profile;
use crate::{
    AlertSeverity, CalibrationInfo, CalibrationPoint, DitherSpec, GuideFrameSnapshot,
    GuideStepRecord, Guider, GuiderAlert, GuiderError, GuiderNotification, GuiderSource,
    GuiderState, GuiderStatus, LockPosition, PulseDirection, SettleProgress, SettleReport,
    SettleSpec, StarInfo, StarSelection,
};

/// Default timeout of a JSON-RPC request (PINS `SendMessage` default, 60 s).
pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(60);

/// Errors of the PHD2 transport and methods.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Phd2Error {
    /// Not connected to the event server.
    #[error("not connected to PHD2")]
    NotConnected,
    /// The connection dropped while a request was pending.
    #[error("PHD2 connection lost")]
    ConnectionLost,
    /// No response in time.
    #[error("timed out waiting for PHD2 response to `{method}`")]
    Timeout {
        /// Method name.
        method: String,
    },
    /// PHD2 answered with a JSON-RPC error.
    #[error("PHD2 error {code}: {message}")]
    Rpc {
        /// Error code.
        code: i64,
        /// Message.
        message: String,
    },
    /// Socket error.
    #[error("PHD2 I/O error: {0}")]
    Io(String),
    /// Unexpected response shape.
    #[error("unexpected PHD2 response: {0}")]
    Protocol(String),
    /// Starting PHD2 failed.
    #[error("PHD2 launch failed: {0}")]
    Launch(String),
}

impl From<Phd2Error> for GuiderError {
    fn from(e: Phd2Error) -> Self {
        match e {
            Phd2Error::NotConnected => GuiderError::NotConnected,
            Phd2Error::Timeout { method } => GuiderError::Timeout(format!("PHD2 `{method}`")),
            other => GuiderError::Failed(other.to_string()),
        }
    }
}

/// What [`Phd2Client::subscribe`] delivers.
#[derive(Clone, Debug, PartialEq)]
pub enum Phd2ClientEvent {
    /// The TCP connection is up.
    Connected,
    /// An event pushed by PHD2.
    Event(Phd2EventMessage),
    /// The connection closed (by PHD2, by an error or by [`Phd2Client::disconnect`]).
    Disconnected {
        /// Why.
        reason: String,
    },
}

#[derive(Default)]
struct ConnState {
    host: String,
    port: u16,
    session: u64,
    version: Option<VersionEvent>,
    app_state: Option<Phd2AppState>,
    reader: Option<JoinHandle<()>>,
    last_error: Option<String>,
}

struct ClientInner {
    writer: tokio::sync::Mutex<Option<OwnedWriteHalf>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    next_id: AtomicU64,
    events: broadcast::Sender<Phd2ClientEvent>,
    connected: watch::Sender<bool>,
    conn: Mutex<ConnState>,
    rpc_timeout: Mutex<Duration>,
}

/// The PHD2 event-server connection: request/response matching by id, event dispatch.
///
/// Cheap to clone; all clones share one connection.
#[derive(Clone)]
pub struct Phd2Client {
    inner: Arc<ClientInner>,
}

impl Default for Phd2Client {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Phd2Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Phd2Client")
            .field("connected", &self.is_connected())
            .finish_non_exhaustive()
    }
}

struct PendingGuard<'a> {
    inner: &'a ClientInner,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.inner.pending.lock().remove(&self.id);
    }
}

impl Phd2Client {
    /// A disconnected client.
    #[must_use]
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(1024);
        let (connected, _) = watch::channel(false);
        Self {
            inner: Arc::new(ClientInner {
                writer: tokio::sync::Mutex::new(None),
                pending: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                events,
                connected,
                conn: Mutex::new(ConnState::default()),
                rpc_timeout: Mutex::new(DEFAULT_RPC_TIMEOUT),
            }),
        }
    }

    /// Set the default request timeout.
    pub fn set_rpc_timeout(&self, timeout: Duration) {
        *self.inner.rpc_timeout.lock() = timeout;
    }

    /// Subscribe to connection changes and PHD2 events (lossy for slow subscribers).
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Phd2ClientEvent> {
        self.inner.events.subscribe()
    }

    /// Watch the connection flag.
    #[must_use]
    pub fn connected_watch(&self) -> watch::Receiver<bool> {
        self.inner.connected.subscribe()
    }

    /// Connected to the event server.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        *self.inner.connected.borrow()
    }

    /// The `Version` event of the current connection.
    #[must_use]
    pub fn version(&self) -> Option<VersionEvent> {
        self.inner.conn.lock().version.clone()
    }

    /// Last application state reported by an `AppState` event or `get_app_state`.
    #[must_use]
    pub fn cached_app_state(&self) -> Option<Phd2AppState> {
        self.inner.conn.lock().app_state
    }

    /// Host and port of the current (or last) connection.
    #[must_use]
    pub fn endpoint(&self) -> (String, u16) {
        let c = self.inner.conn.lock();
        (c.host.clone(), c.port)
    }

    /// Reason of the last connection failure or loss.
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.inner.conn.lock().last_error.clone()
    }

    /// Connect to `host:port` (closing an existing connection first).
    pub async fn connect(&self, host: &str, port: u16, timeout: Duration) -> Result<(), Phd2Error> {
        if self.is_connected() {
            self.disconnect().await;
        }
        let stream = match launch::connect_tcp(host, port, timeout).await {
            Ok(s) => s,
            Err(e) => {
                let err = if e.kind() == std::io::ErrorKind::TimedOut {
                    Phd2Error::Timeout {
                        method: format!("connect {host}:{port}"),
                    }
                } else {
                    Phd2Error::Io(format!("connect to {host}:{port}: {e}"))
                };
                self.inner.conn.lock().last_error = Some(err.to_string());
                return Err(err);
            }
        };
        let _ = stream.set_nodelay(true);
        let (read, write) = stream.into_split();
        *self.inner.writer.lock().await = Some(write);
        let session = {
            let mut c = self.inner.conn.lock();
            c.session += 1;
            host.clone_into(&mut c.host);
            c.port = port;
            c.version = None;
            c.app_state = None;
            c.last_error = None;
            c.session
        };
        self.inner.connected.send_replace(true);
        let _ = self.inner.events.send(Phd2ClientEvent::Connected);
        let inner = Arc::clone(&self.inner);
        let handle = tokio::spawn(reader_loop(inner, read, session));
        self.inner.conn.lock().reader = Some(handle);
        tracing::info!(%host, port, "connected to PHD2 event server");
        Ok(())
    }

    /// Close the connection; pending requests fail with [`Phd2Error::ConnectionLost`].
    pub async fn disconnect(&self) {
        let (handle, session) = {
            let mut c = self.inner.conn.lock();
            (c.reader.take(), c.session)
        };
        if let Some(h) = handle {
            h.abort();
        }
        teardown(&self.inner, session, "disconnected by client").await;
    }

    /// Abort the reader task without awaiting (used on drop).
    fn abort_reader(&self) {
        if let Some(h) = self.inner.conn.lock().reader.take() {
            h.abort();
        }
    }

    /// Generic JSON-RPC call with the default timeout. `params` is an array, an object or
    /// `Value::Null` (no params). Returns the `result` member.
    pub async fn rpc(&self, method: &str, params: Value) -> Result<Value, Phd2Error> {
        let timeout = *self.inner.rpc_timeout.lock();
        self.call(method, params, timeout).await
    }

    /// JSON-RPC call with an explicit timeout.
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, Phd2Error> {
        if !self.is_connected() {
            return Err(Phd2Error::NotConnected);
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.inner.pending.lock().insert(id, tx);
        let _guard = PendingGuard {
            inner: &self.inner,
            id,
        };
        let mut msg = json!({ "method": method, "id": id });
        if !params.is_null() {
            msg["params"] = params;
        }
        let mut line =
            serde_json::to_string(&msg).map_err(|e| Phd2Error::Protocol(e.to_string()))?;
        line.push('\n');
        tracing::debug!(%line, "PHD2 request");
        {
            let mut w = self.inner.writer.lock().await;
            let Some(w) = w.as_mut() else {
                return Err(Phd2Error::NotConnected);
            };
            let write = async {
                w.write_all(line.as_bytes()).await?;
                w.flush().await
            };
            match tokio::time::timeout(timeout, write).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(Phd2Error::Io(e.to_string())),
                Err(_) => {
                    return Err(Phd2Error::Timeout {
                        method: method.to_owned(),
                    });
                }
            }
        }
        match tokio::time::timeout(timeout, rx).await {
            Err(_) => Err(Phd2Error::Timeout {
                method: method.to_owned(),
            }),
            Ok(Err(_)) => Err(Phd2Error::ConnectionLost),
            Ok(Ok(v)) => parse_response(&v),
        }
    }

    /// Typed call with the default timeout.
    pub async fn call_as<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, Phd2Error> {
        let v = self.rpc(method, params).await?;
        serde_json::from_value(v.clone())
            .map_err(|e| Phd2Error::Protocol(format!("`{method}` returned {v}: {e}")))
    }

    pub(crate) fn set_cached_app_state(&self, s: Phd2AppState) {
        self.inner.conn.lock().app_state = Some(s);
    }
}

fn parse_response(v: &Value) -> Result<Value, Phd2Error> {
    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        return Err(Phd2Error::Rpc {
            code: err.get("code").and_then(Value::as_i64).unwrap_or(-1),
            message: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_owned(),
        });
    }
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}

async fn reader_loop(inner: Arc<ClientInner>, read: OwnedReadHalf, session: u64) {
    let mut lines = BufReader::new(read).lines();
    let reason = loop {
        match lines.next_line().await {
            Ok(Some(line)) => handle_line(&inner, &line),
            Ok(None) => break "PHD2 closed the connection".to_owned(),
            Err(e) => break format!("PHD2 connection error: {e}"),
        }
    };
    tracing::warn!(%reason, "PHD2 connection lost");
    teardown(&inner, session, &reason).await;
}

fn handle_line(inner: &ClientInner, line: &str) {
    let line = line.trim();
    if !line.starts_with('{') {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        tracing::debug!(%line, "ignoring malformed PHD2 line");
        return;
    };
    if let Some(parsed) = Phd2Event::parse(&v) {
        match parsed {
            Ok(msg) => {
                tracing::trace!(event = msg.event.name(), "PHD2 event");
                {
                    let mut c = inner.conn.lock();
                    match &msg.event {
                        Phd2Event::Version(ver) => c.version = Some(ver.clone()),
                        Phd2Event::AppState(a) => c.app_state = Phd2AppState::parse(&a.state),
                        _ => {}
                    }
                }
                let _ = inner.events.send(Phd2ClientEvent::Event(msg));
            }
            Err(e) => tracing::debug!(%line, error = %e, "ignoring unparsable PHD2 event"),
        }
        return;
    }
    if let Some(id) = v.get("id").and_then(Value::as_u64) {
        tracing::debug!(%line, "PHD2 response");
        if let Some(tx) = inner.pending.lock().remove(&id) {
            let _ = tx.send(v);
        }
    }
}

async fn teardown(inner: &ClientInner, session: u64, reason: &str) {
    {
        let mut c = inner.conn.lock();
        if c.session != session {
            return;
        }
        // Invalidate this session so a second teardown is a no-op.
        c.session += 1;
        c.app_state = None;
        c.reader = None;
        if reason != "disconnected by client" {
            c.last_error = Some(reason.to_owned());
        }
    }
    if let Some(mut w) = inner.writer.lock().await.take() {
        let _ = w.shutdown().await;
    }
    inner.pending.lock().clear();
    let was = inner.connected.send_replace(false);
    if was {
        let _ = inner.events.send(Phd2ClientEvent::Disconnected {
            reason: reason.to_owned(),
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Guider
// ---------------------------------------------------------------------------------------------

/// Delays and timeouts of the PHD2 flows; the defaults are the PINS values.
#[derive(Clone, Debug, PartialEq)]
pub struct Phd2Timings {
    /// TCP connect timeout.
    pub connect_timeout: Duration,
    /// Default request timeout (PINS 60 s).
    pub rpc_timeout: Duration,
    /// Polling interval of `get_app_state` / `get_lock_position` waits (PINS 1 s).
    pub poll_interval: Duration,
    /// Extra time after the settle timeout before giving up on `SettleDone` (PINS 10 s).
    pub settle_failsafe_extra: Duration,
    /// Wait after `loop` before `find_star` (PINS 5 s).
    pub loop_start_delay: Duration,
    /// Added to one exposure before `find_star` (PINS 1 s).
    pub exposure_extra: Duration,
    /// Wait before checking calibration after `guide` (PINS 5 s).
    pub calibration_start_delay: Duration,
    /// Star selection timeout after `guide` (PINS 30 s).
    pub star_select_timeout: Duration,
    /// Pauses between start-guiding retries (PINS 1 s, then 5 s after stopping).
    pub retry_delays: (Duration, Duration),
    /// Waiting for `Stopped` after `stop_capture` (PINS 10 s).
    pub stop_timeout: Duration,
    /// Waiting for the pause or resume to show in the app state (PINS 60 s for resume).
    pub pause_timeout: Duration,
    /// Waiting for a launched PHD2 to open its port (PINS 2 s + 10 s).
    pub launch_timeout: Duration,
    /// Waiting for a launched PHD2 to exit after `shutdown`.
    pub shutdown_grace: Duration,
}

impl Default for Phd2Timings {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            rpc_timeout: DEFAULT_RPC_TIMEOUT,
            poll_interval: Duration::from_secs(1),
            settle_failsafe_extra: Duration::from_secs(10),
            loop_start_delay: Duration::from_secs(5),
            exposure_extra: Duration::from_secs(1),
            calibration_start_delay: Duration::from_secs(5),
            star_select_timeout: Duration::from_secs(30),
            retry_delays: (Duration::from_secs(1), Duration::from_secs(5)),
            stop_timeout: Duration::from_secs(10),
            pause_timeout: Duration::from_secs(60),
            launch_timeout: Duration::from_secs(20),
            shutdown_grace: Duration::from_secs(15),
        }
    }
}

/// Configuration of a [`Phd2Guider`] (mirrors `settings.guiding.phd2` plus the NINA guider
/// options the PHD2 flows use).
#[derive(Clone, Debug, PartialEq)]
pub struct Phd2GuiderConfig {
    /// Event-server host.
    pub host: String,
    /// Base port (4400); the instance's port is `port + instance − 1`.
    pub port: u16,
    /// PHD2 instance number (1-based).
    pub instance: u32,
    /// PHD2 executable; `None` = [`launch::default_exe_path`].
    pub exe_path: Option<PathBuf>,
    /// Profile (name or id) selected on connect; `None` keeps PHD2's current profile.
    pub profile: Option<String>,
    /// Start PHD2 when its port is closed (local host only).
    pub auto_launch: bool,
    /// Star search region as percentage of the frame (NINA `PHD2ROIPct`, 100 = whole frame).
    pub roi_pct: u32,
    /// Retry `guide` up to 3 times (NINA `AutoRetryStartGuiding`).
    pub auto_retry_start_guiding: bool,
    /// Time allowed for guiding to begin per attempt (NINA
    /// `AutoRetryStartGuidingTimeoutSeconds`).
    pub start_guiding_timeout: Duration,
    /// Guide steps in the status RMS (latest steps since guiding started).
    pub rms_history: usize,
    /// Delays and timeouts.
    pub timings: Phd2Timings,
}

impl Default for Phd2GuiderConfig {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: launch::DEFAULT_BASE_PORT,
            instance: 1,
            exe_path: None,
            profile: None,
            auto_launch: true,
            roi_pct: 100,
            auto_retry_start_guiding: false,
            start_guiding_timeout: Duration::from_secs(60),
            rms_history: 100,
            timings: Phd2Timings::default(),
        }
    }
}

impl Phd2GuiderConfig {
    /// TCP port of the configured instance.
    #[must_use]
    pub fn instance_port(&self) -> u16 {
        launch::instance_port(self.port, self.instance)
    }
}

const STEP_RING: usize = 8192;

#[derive(Default)]
struct Steps {
    ring: VecDeque<GuideStepRecord>,
    next_seq: u64,
    /// First `seq` of the current guiding run (status RMS window).
    run_start_seq: u64,
}

#[derive(Clone, Debug, Default)]
struct SettleSignal {
    done: u64,
    last: Option<SettleReport>,
}

struct GInner {
    cfg: Mutex<Phd2GuiderConfig>,
    client: Phd2Client,
    status: watch::Sender<GuiderStatus>,
    notes: broadcast::Sender<GuiderNotification>,
    steps: Mutex<Steps>,
    calibration: Mutex<Option<CalibrationInfo>>,
    settle: watch::Sender<SettleSignal>,
    settle_started: Mutex<Option<Instant>>,
    profiles: Mutex<(Vec<Phd2Profile>, Option<Phd2Profile>)>,
    process: tokio::sync::Mutex<Option<Phd2Process>>,
    launched: std::sync::atomic::AtomicBool,
    op: tokio::sync::Mutex<()>,
    pump_rx: Mutex<Option<broadcast::Receiver<Phd2ClientEvent>>>,
    pump: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for GInner {
    fn drop(&mut self) {
        if let Some(h) = self.pump.lock().take() {
            h.abort();
        }
        self.client.abort_reader();
    }
}

/// PHD2 as guider source (PINS `PHD2Guider`).
#[derive(Clone)]
pub struct Phd2Guider {
    inner: Arc<GInner>,
}

impl std::fmt::Debug for Phd2Guider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Phd2Guider")
            .field("state", &self.inner.status.borrow().state)
            .finish_non_exhaustive()
    }
}

async fn sleep_ct(d: Duration, ct: &CancellationToken) -> Result<(), GuiderError> {
    tokio::select! {
        () = ct.cancelled() => Err(GuiderError::Cancelled),
        () = tokio::time::sleep(d) => Ok(()),
    }
}

impl Phd2Guider {
    /// A disconnected PHD2 guider.
    #[must_use]
    pub fn new(cfg: Phd2GuiderConfig) -> Self {
        let client = Phd2Client::new();
        client.set_rpc_timeout(cfg.timings.rpc_timeout);
        let rx = client.subscribe();
        let (status, _) = watch::channel(GuiderStatus {
            source: GuiderSource::Phd2,
            ..GuiderStatus::default()
        });
        let (notes, _) = broadcast::channel(1024);
        let (settle, _) = watch::channel(SettleSignal::default());
        Self {
            inner: Arc::new(GInner {
                cfg: Mutex::new(cfg),
                client,
                status,
                notes,
                steps: Mutex::new(Steps::default()),
                calibration: Mutex::new(None),
                settle,
                settle_started: Mutex::new(None),
                profiles: Mutex::new((Vec::new(), None)),
                process: tokio::sync::Mutex::new(None),
                launched: std::sync::atomic::AtomicBool::new(false),
                op: tokio::sync::Mutex::new(()),
                pump_rx: Mutex::new(Some(rx)),
                pump: Mutex::new(None),
            }),
        }
    }

    /// The underlying client (typed methods and the generic [`Phd2Client::rpc`]).
    #[must_use]
    pub fn client(&self) -> &Phd2Client {
        &self.inner.client
    }

    /// Current configuration.
    #[must_use]
    pub fn config(&self) -> Phd2GuiderConfig {
        self.inner.cfg.lock().clone()
    }

    /// Replace the configuration (takes effect on the next connect).
    pub fn set_config(&self, cfg: Phd2GuiderConfig) {
        self.inner.client.set_rpc_timeout(cfg.timings.rpc_timeout);
        *self.inner.cfg.lock() = cfg;
    }

    /// This guider started the PHD2 process.
    #[must_use]
    pub fn launched(&self) -> bool {
        self.inner.launched.load(Ordering::Relaxed)
    }

    /// Profiles read on connect (or by [`Phd2Guider::refresh_profiles`]) and the active one.
    #[must_use]
    pub fn profiles(&self) -> (Vec<Phd2Profile>, Option<Phd2Profile>) {
        self.inner.profiles.lock().clone()
    }

    /// Connection summary for `GET /phd2/connection`.
    #[must_use]
    pub fn connection_info(&self) -> Phd2ConnectionDto {
        let cfg = self.inner.cfg.lock().clone();
        let client = &self.inner.client;
        let connected = client.is_connected();
        let (host, port) = if connected {
            client.endpoint()
        } else {
            (cfg.host.clone(), cfg.instance_port())
        };
        let version = client.version();
        let st = self.inner.status.borrow();
        Phd2ConnectionDto {
            connected,
            host,
            port,
            instance: cfg.instance,
            version: version.as_ref().map(|v| v.phd_version.clone()),
            subversion: version
                .as_ref()
                .map(|v| v.phd_subver.clone())
                .filter(|s| !s.is_empty()),
            app_state: client.cached_app_state().map(|s| s.as_str().to_owned()),
            equipment_connected: connected && st.camera_name.is_some(),
            launched: self.launched(),
            last_error: st.last_error.clone().or_else(|| client.last_error()),
        }
    }

    fn ensure_connected(&self) -> Result<(), GuiderError> {
        if self.inner.client.is_connected() {
            Ok(())
        } else {
            Err(GuiderError::NotConnected)
        }
    }

    /// Re-read the profile list and the active profile.
    pub async fn refresh_profiles(&self) -> Result<(Vec<Phd2Profile>, Phd2Profile), Phd2Error> {
        let client = &self.inner.client;
        let active = client.get_profile().await?;
        let list = client.get_profiles().await?;
        *self.inner.profiles.lock() = (list.clone(), Some(active.clone()));
        Ok((list, active))
    }

    /// Select a PHD2 profile by name or id (PINS `ChangeProfile`: stop capture, disconnect
    /// the equipment, `set_profile`, reconnect the equipment).
    pub async fn select_profile(&self, key: &str) -> Result<Phd2Profile, GuiderError> {
        self.ensure_connected()?;
        let (list, active) = self.refresh_profiles().await?;
        let Some(target) = Phd2Profile::find(&list, key).cloned() else {
            return Err(GuiderError::Failed(format!(
                "PHD2 profile `{key}` not found (active: `{}`)",
                active.name
            )));
        };
        if target.id == active.id {
            return Ok(target);
        }
        self.disconnect_equipment().await;
        self.inner.client.set_profile(target.id).await?;
        self.ensure_equipment_connected().await?;
        self.refresh_profiles().await?;
        self.refresh_after_connect().await;
        Ok(target)
    }

    /// Connect or disconnect PHD2's equipment.
    pub async fn set_equipment_connected(&self, connected: bool) -> Result<(), GuiderError> {
        self.ensure_connected()?;
        if connected {
            self.ensure_equipment_connected().await?;
        } else {
            self.disconnect_equipment().await;
        }
        self.refresh_after_connect().await;
        Ok(())
    }

    /// PINS `EnsurePHD2EquipmentConnected`.
    async fn ensure_equipment_connected(&self) -> Result<(), Phd2Error> {
        let client = &self.inner.client;
        if !client.get_connected().await? {
            client.set_connected(true).await?;
        }
        Ok(())
    }

    /// PINS `DisconnectPHD2Equipment`.
    async fn disconnect_equipment(&self) {
        let _ = self.stop_capture_and_wait().await;
        if let Err(e) = self.inner.client.set_connected(false).await {
            tracing::error!(error = %e, "failed to disconnect PHD2 equipment");
        }
    }

    /// Disconnect; with `shutdown` a PHD2 process started by this guider is closed with
    /// `shutdown` (killed if it does not exit).
    pub async fn disconnect_with(&self, shutdown: bool) -> Result<(), GuiderError> {
        if self.inner.client.is_connected() {
            let _ = self.stop_guiding_impl().await;
        }
        let process = if shutdown {
            self.inner.process.lock().await.take()
        } else {
            None
        };
        if let Some(p) = process {
            let grace = self.inner.cfg.lock().timings.shutdown_grace;
            let client = self.inner.client.clone();
            let res = p.shutdown(Some(&client), grace).await;
            self.inner.launched.store(false, Ordering::Relaxed);
            if let Err(e) = res {
                tracing::warn!(error = %e, "PHD2 shutdown");
            }
        }
        self.inner.client.disconnect().await;
        self.inner.set_disconnected(None);
        Ok(())
    }

    fn start_pump(&self) {
        let mut pump = self.inner.pump.lock();
        if pump.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let rx = self
            .inner
            .pump_rx
            .lock()
            .take()
            .unwrap_or_else(|| self.inner.client.subscribe());
        let weak = Arc::downgrade(&self.inner);
        *pump = Some(tokio::spawn(pump_loop(weak, rx)));
    }

    async fn connect_impl(&self) -> Result<(), GuiderError> {
        let cfg = self.inner.cfg.lock().clone();
        let port = cfg.instance_port();
        let t = cfg.timings.clone();
        self.start_pump();
        self.inner.update(|s| {
            s.state = GuiderState::Connecting;
            s.last_error = None;
        });

        if cfg.auto_launch
            && launch::is_loopback_host(&cfg.host)
            && !launch::probe_port(&cfg.host, port, Duration::from_millis(500)).await
        {
            let exe = cfg
                .exe_path
                .clone()
                .unwrap_or_else(launch::default_exe_path);
            let p = launch::launch(&exe, cfg.instance, &cfg.host, port, t.launch_timeout).await?;
            *self.inner.process.lock().await = Some(p);
            self.inner.launched.store(true, Ordering::Relaxed);
        }

        self.inner
            .client
            .connect(&cfg.host, port, t.connect_timeout)
            .await?;

        // PINS Connect: profiles, profile selection, equipment.
        match self.refresh_profiles().await {
            Ok((_, active)) => {
                if let Some(key) = cfg.profile.as_deref().filter(|k| !k.trim().is_empty()) {
                    let differs = Phd2Profile::find(&self.inner.profiles.lock().0, key)
                        .is_none_or(|p| p.id != active.id);
                    if differs && let Err(e) = self.select_profile(key).await {
                        self.inner.alert(AlertSeverity::Warning, &e.to_string());
                    }
                }
            }
            Err(e) => self.inner.alert(
                AlertSeverity::Warning,
                &format!("failed to read PHD2 profiles: {e}"),
            ),
        }
        if let Err(e) = self.ensure_equipment_connected().await {
            self.inner.alert(
                AlertSeverity::Warning,
                &format!("failed to connect PHD2 equipment: {e}"),
            );
        }
        self.refresh_after_connect().await;
        self.inner.update(|s| s.connected = true);
        Ok(())
    }

    /// Read pixel scale, exposure, equipment, state, calibration and lock position.
    async fn refresh_after_connect(&self) {
        let c = &self.inner.client;
        let scale = c.get_pixel_scale().await.ok().flatten();
        let exposure = c.get_exposure().await.ok();
        let camera = c
            .get_current_equipment()
            .await
            .ok()
            .and_then(|e| e.camera)
            .filter(|d| d.connected)
            .map(|d| d.name);
        let state = c.get_app_state().await.ok();
        let calibrated = c.get_calibrated().await.unwrap_or(false);
        let lock = c.get_lock_position().await.ok().flatten();
        self.inner.update(|s| {
            s.pixel_scale_arcsec = scale;
            s.exposure_s = exposure.map(|ms| f64::from(ms) / 1000.0);
            s.camera_name = camera;
            if let Some(st) = state {
                s.state = st.to_guider_state();
            } else if s.state == GuiderState::Connecting {
                s.state = GuiderState::Stopped;
            }
            s.calibrated = calibrated;
            s.lock_position = lock;
        });
        if calibrated {
            self.inner.refresh_calibration().await;
        } else {
            *self.inner.calibration.lock() = None;
        }
    }

    async fn app_state(&self) -> Result<Phd2AppState, GuiderError> {
        let s = self.inner.client.get_app_state().await?;
        Ok(s)
    }

    /// PINS `WaitForAppState` (polling).
    async fn wait_app_state(
        &self,
        target: Phd2AppState,
        ct: &CancellationToken,
    ) -> Result<(), GuiderError> {
        let poll = self.inner.cfg.lock().timings.poll_interval;
        loop {
            if self.app_state().await? == target {
                return Ok(());
            }
            sleep_ct(poll, ct).await?;
        }
    }

    /// PINS `WaitForCalibrationFinished`.
    async fn wait_calibration_finished(&self, ct: &CancellationToken) -> Result<(), GuiderError> {
        let poll = self.inner.cfg.lock().timings.poll_interval;
        while self.app_state().await? == Phd2AppState::Calibrating {
            sleep_ct(poll, ct).await?;
        }
        Ok(())
    }

    /// PINS `WaitForStarSelected`: poll the lock position for up to 30 s.
    async fn wait_star_selected(&self, ct: &CancellationToken) -> Result<bool, GuiderError> {
        let (poll, limit) = {
            let c = self.inner.cfg.lock();
            (c.timings.poll_interval, c.timings.star_select_timeout)
        };
        let start = Instant::now();
        loop {
            if self.inner.client.get_lock_position().await?.is_some() {
                return Ok(true);
            }
            if start.elapsed() >= limit {
                tracing::error!("failed to select a PHD2 guide star after {limit:?}");
                return Ok(false);
            }
            sleep_ct(poll, ct).await?;
        }
    }

    /// PINS `StopCapture`: `stop_capture` (10 s) and wait for `Stopped`.
    async fn stop_capture_and_wait(&self) -> Result<(), GuiderError> {
        let t = self.inner.cfg.lock().timings.stop_timeout;
        self.inner
            .client
            .call("stop_capture", Value::Null, t)
            .await?;
        let ct = CancellationToken::new();
        match tokio::time::timeout(t, self.wait_app_state(Phd2AppState::Stopped, &ct)).await {
            Ok(r) => r,
            Err(_) => Err(GuiderError::Timeout("PHD2 did not stop".into())),
        }
    }

    /// PINS `StopGuiding`: no-op when already stopped.
    async fn stop_guiding_impl(&self) -> Result<(), GuiderError> {
        self.ensure_connected()?;
        if self.app_state().await? == Phd2AppState::Stopped {
            tracing::info!("PHD2 stop guiding skipped, already stopped");
            return Ok(());
        }
        self.stop_capture_and_wait().await
    }

    /// NINA `GetROI`: centred search region of `roi_pct` % of the frame.
    async fn roi(&self) -> Option<[i32; 4]> {
        let pct = self.inner.cfg.lock().roi_pct;
        if pct >= 100 {
            return None;
        }
        let (w, h) = self.inner.client.get_camera_frame_size().await.ok()?;
        Some(roi_for(w, h, pct))
    }

    /// PINS `WaitForSettling` before a new command: wait while a settle is running.
    async fn wait_running_settle(
        &self,
        settle: &SettleSpec,
        ct: &CancellationToken,
    ) -> Result<(), GuiderError> {
        if !self.inner.status.borrow().settling {
            return Ok(());
        }
        let extra = self.inner.cfg.lock().timings.settle_failsafe_extra;
        let limit = Duration::from_secs_f64(settle.timeout_s.max(0.0)) + extra;
        let mut rx = self.inner.status.subscribe();
        tokio::select! {
            () = ct.cancelled() => Err(GuiderError::Cancelled),
            () = tokio::time::sleep(limit) => {
                tracing::warn!("PHD2 did not send SettleDone in time; continuing");
                self.inner.update(|s| { s.settling = false; s.settle = None; });
                Ok(())
            }
            r = rx.wait_for(|s| !s.settling) => r.map(|_| ()).map_err(|_| GuiderError::NotConnected),
        }
    }

    fn settle_mark(&self) -> u64 {
        self.inner.settle.borrow().done
    }

    /// Wait for the `SettleDone` after `mark`; PINS failsafe of timeout + 10 s.
    async fn wait_settle(
        &self,
        mark: u64,
        settle: &SettleSpec,
        ct: &CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        let extra = self.inner.cfg.lock().timings.settle_failsafe_extra;
        let limit = Duration::from_secs_f64(settle.timeout_s.max(0.0)) + extra;
        let start = Instant::now();
        let mut rx = self.inner.settle.subscribe();
        let mut conn = self.inner.client.connected_watch();
        let res = tokio::select! {
            () = ct.cancelled() => Err(GuiderError::Cancelled),
            () = tokio::time::sleep(limit) => {
                let msg = format!(
                    "PHD2 did not send SettleDone within {:.0} s (settle timeout + {} s); skipping",
                    settle.timeout_s,
                    extra.as_secs()
                );
                tracing::warn!("{msg}");
                self.inner.alert(AlertSeverity::Warning, &msg);
                Ok(SettleReport {
                    success: false,
                    error: Some(msg),
                    duration_s: start.elapsed().as_secs_f64(),
                    ..SettleReport::default()
                })
            }
            r = rx.wait_for(|s| s.done > mark) => match r {
                Ok(s) => Ok(s.last.clone().unwrap_or_default()),
                Err(_) => Err(GuiderError::NotConnected),
            },
            r = conn.wait_for(|c| !*c) => {
                let _ = r;
                Err(GuiderError::NotConnected)
            }
        };
        if res.is_err() || res.as_ref().is_ok_and(|r| r.error.is_some() && !r.success) {
            self.inner.update(|s| {
                s.settling = false;
                s.settle = None;
            });
        }
        res
    }

    /// PINS `StartGuidingPrivate` (with settle wait).
    async fn start_guiding_impl(
        &self,
        force_calibration: bool,
        settle: SettleSpec,
        ct: &CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        self.ensure_connected()?;
        let _op = self.inner.op.try_lock().map_err(|_| GuiderError::Busy)?;
        let cfg = self.inner.cfg.lock().clone();
        let t = cfg.timings.clone();

        let state = self.app_state().await?;
        if state == Phd2AppState::Guiding {
            tracing::info!("PHD2 is already guiding; skipping start guiding");
            return Ok(SettleReport {
                success: true,
                ..SettleReport::default()
            });
        }
        if state == Phd2AppState::LostLock {
            tracing::info!("PHD2 lost the guide star; stopping before starting again");
            let _ = self.stop_capture_and_wait().await;
        }
        if state == Phd2AppState::Calibrating {
            tracing::info!("PHD2 is calibrating; waiting for calibration to finish");
            self.wait_calibration_finished(ct).await?;
        }
        let calibrated = if force_calibration {
            false
        } else {
            self.inner.client.get_calibrated().await.unwrap_or(false)
        };

        let max_retries = if cfg.auto_retry_start_guiding { 3 } else { 1 };
        let mut retries = 1;
        loop {
            if ct.is_cancelled() {
                return Err(GuiderError::Cancelled);
            }
            // TryStartGuideCommand
            self.wait_running_settle(&settle, ct).await?;
            let mark = self.settle_mark();
            let roi = self.roi().await;
            tracing::info!(recalibrate = force_calibration, "PHD2 start guiding");
            self.inner
                .client
                .guide(Phd2Settle::from(settle), force_calibration, roi)
                .await?;

            if self.wait_star_selected(ct).await? {
                if !calibrated {
                    sleep_ct(t.calibration_start_delay, ct).await?;
                    self.wait_calibration_finished(ct).await?;
                }
                let started = tokio::time::timeout(
                    cfg.start_guiding_timeout,
                    self.wait_app_state(Phd2AppState::Guiding, ct),
                )
                .await;
                if let Ok(r) = started {
                    r?;
                    self.inner.settle_expected(mark);
                    return self.wait_settle(mark, &settle, ct).await;
                }
            }
            retries += 1;
            if retries > max_retries {
                tracing::warn!("PHD2 start guiding failed after {max_retries} attempt(s)");
                return Err(GuiderError::Timeout(format!(
                    "PHD2 did not start guiding after {max_retries} attempt(s)"
                )));
            }
            tracing::warn!(
                "PHD2 start guiding timed out; retrying, attempt {retries} / {max_retries}"
            );
            sleep_ct(t.retry_delays.0, ct).await?;
            let _ = self.stop_capture_and_wait().await;
            sleep_ct(t.retry_delays.1, ct).await?;
        }
    }

    /// PINS `Dither`.
    async fn dither_impl(
        &self,
        d: DitherSpec,
        ct: &CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        self.ensure_connected()?;
        let _op = self.inner.op.try_lock().map_err(|_| GuiderError::Busy)?;
        let state = self.app_state().await?;
        if state != Phd2AppState::Guiding {
            return Err(GuiderError::InvalidState(
                if state == Phd2AppState::LostLock {
                    "dither skipped: PHD2 lost the guide star".into()
                } else {
                    format!("dither skipped: PHD2 is not guiding ({state})")
                },
            ));
        }
        self.wait_running_settle(&d.settle, ct).await?;
        let mark = self.settle_mark();
        self.inner
            .client
            .dither(d.pixels, d.ra_only, Phd2Settle::from(d.settle))
            .await?;
        self.inner.settle_expected(mark);
        self.wait_settle(mark, &d.settle, ct).await
    }

    /// PINS `Pause`.
    async fn set_paused_impl(&self, paused: bool) -> Result<(), GuiderError> {
        self.ensure_connected()?;
        let t = self.inner.cfg.lock().timings.clone();
        self.inner.client.set_paused(paused, false).await?;
        let start = Instant::now();
        loop {
            let is_paused = self.app_state().await? == Phd2AppState::Paused;
            if is_paused == paused {
                return Ok(());
            }
            if start.elapsed() >= t.pause_timeout {
                let msg = if paused {
                    "PHD2 did not report Paused"
                } else {
                    "PHD2 did not resume"
                };
                tracing::warn!("{msg}");
                if paused {
                    return Err(GuiderError::Timeout(msg.into()));
                }
                // PINS: failsafe when PHD2 does not send the resume, continue.
                self.inner.alert(AlertSeverity::Warning, msg);
                return Ok(());
            }
            tokio::time::sleep(t.poll_interval.min(Duration::from_millis(500))).await;
        }
    }

    /// PINS `AutoSelectGuideStar`.
    async fn auto_select_impl(&self) -> Result<(), GuiderError> {
        self.ensure_connected()?;
        let t = self.inner.cfg.lock().timings.clone();
        let c = &self.inner.client;
        if self.app_state().await? != Phd2AppState::Looping {
            c.loop_exposures().await?;
            tokio::time::sleep(t.loop_start_delay).await;
        }
        let exposure_ms = c.get_exposure().await?;
        tokio::time::sleep(Duration::from_millis(u64::from(exposure_ms)) + t.exposure_extra).await;
        let roi = self.roi().await;
        let pos = c.find_star(roi).await?;
        self.inner.update(|s| {
            s.lock_position = Some(LockPosition { x: pos.0, y: pos.1 });
        });
        Ok(())
    }

    async fn select_star_impl(&self, x: f64, y: f64) -> Result<StarSelection, GuiderError> {
        self.ensure_connected()?;
        let c = &self.inner.client;
        c.set_lock_position(x, y, false).await?;
        let lock = c
            .get_lock_position()
            .await?
            .unwrap_or(LockPosition { x, y });
        self.inner.update(|s| s.lock_position = Some(lock));
        Ok(StarSelection {
            star: StarInfo {
                x: lock.x,
                y: lock.y,
                snr: 0.0,
                mass: 0.0,
                hfd: 0.0,
                is_primary: true,
                used: true,
                weight: 1.0,
                reject_reason: None,
            },
            secondary_stars: 0,
        })
    }

    /// PINS `ClearCalibration`.
    async fn clear_calibration_impl(&self) -> Result<(), GuiderError> {
        self.ensure_connected()?;
        self.inner
            .client
            .clear_calibration(super::methods::Phd2ClearCalibration::Both)
            .await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        *self.inner.calibration.lock() = None;
        self.inner.update(|s| s.calibrated = false);
        Ok(())
    }
}

/// NINA `GetROI` arithmetic.
#[must_use]
pub fn roi_for(width: u32, height: u32, pct: u32) -> [i32; 4] {
    let w = f64::from(width);
    let h = f64::from(height);
    let p = f64::from(pct) / 100.0;
    let half_w = f64::from(width / 2);
    let half_h = f64::from(height / 2);
    #[allow(clippy::cast_possible_truncation)]
    let r = [
        (half_w - half_w * p) as i32,
        (half_h - half_h * p) as i32,
        (w * p) as i32,
        (h * p) as i32,
    ];
    r
}

async fn pump_loop(weak: Weak<GInner>, mut rx: broadcast::Receiver<Phd2ClientEvent>) {
    loop {
        match rx.recv().await {
            Ok(ev) => {
                let Some(g) = weak.upgrade() else { break };
                g.handle(ev);
            }
            Err(broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!("PHD2 event pump lagged by {n} events");
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

fn direction(s: Option<&str>) -> Option<PulseDirection> {
    match s? {
        "North" | "N" | "Up" => Some(PulseDirection::North),
        "South" | "S" | "Down" => Some(PulseDirection::South),
        "East" | "E" | "Left" => Some(PulseDirection::East),
        "West" | "W" | "Right" => Some(PulseDirection::West),
        _ => None,
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn ms(v: f64) -> u32 {
    v.abs().round().min(f64::from(u32::MAX)) as u32
}

/// RMS over guide steps: population standard deviation of the raw RA/Dec distances, total as
/// their quadrature sum, peaks as the largest absolute distance (pixels; arcsec with a scale).
#[must_use]
pub fn rms_of<'a>(
    steps: impl IntoIterator<Item = &'a GuideStepRecord>,
    pixel_scale: Option<f64>,
) -> Option<RmsMeta> {
    let (mut n, mut sr, mut sr2, mut sd, mut sd2, mut pr, mut pd) =
        (0u32, 0.0, 0.0, 0.0, 0.0, 0.0f64, 0.0f64);
    for s in steps {
        n += 1;
        sr += s.ra_distance_raw;
        sr2 += s.ra_distance_raw * s.ra_distance_raw;
        sd += s.dec_distance_raw;
        sd2 += s.dec_distance_raw * s.dec_distance_raw;
        pr = pr.max(s.ra_distance_raw.abs());
        pd = pd.max(s.dec_distance_raw.abs());
    }
    if n == 0 {
        return None;
    }
    let nf = f64::from(n);
    let ra = (sr2 / nf - (sr / nf).powi(2)).max(0.0).sqrt();
    let dec = (sd2 / nf - (sd / nf).powi(2)).max(0.0).sqrt();
    let total = ra.hypot(dec);
    let scale = pixel_scale.unwrap_or(0.0);
    Some(RmsMeta {
        ra_px: ra,
        dec_px: dec,
        total_px: total,
        ra_arcsec: ra * scale,
        dec_arcsec: dec * scale,
        total_arcsec: total * scale,
        peak_ra: pr,
        peak_dec: pd,
    })
}

fn calibration_info(d: &Phd2CalibrationData, scale: Option<f64>) -> CalibrationInfo {
    let ra = d.x_angle.unwrap_or(0.0);
    let dec = d.y_angle.unwrap_or(0.0);
    let mut diff = (ra - dec).rem_euclid(180.0);
    if diff > 90.0 {
        diff = 180.0 - diff;
    }
    let x_rate = d.x_rate.unwrap_or(0.0);
    let y_rate = d.y_rate.unwrap_or(0.0);
    CalibrationInfo {
        time: Some(Timestamp::now()),
        ra_angle_deg: ra,
        dec_angle_deg: dec,
        ra_rate_px_per_s: x_rate,
        dec_rate_px_per_s: y_rate,
        ra_rate_arcsec_per_s: scale.map(|s| x_rate * s),
        dec_rate_arcsec_per_s: scale.map(|s| y_rate * s),
        orthogonality_error_deg: (90.0 - diff).abs(),
        declination_deg: d.declination,
        pier_side: None,
        binning: 1,
        ra_steps: 0,
        dec_steps: 0,
        last_issue: None,
        dec_flip_required: false,
        points: Vec::new(),
    }
}

impl GInner {
    /// Modify the status; emits `StateChanged` when the state changes.
    fn update(&self, f: impl FnOnce(&mut GuiderStatus)) {
        let mut change = None;
        self.status.send_modify(|s| {
            let prev = s.state;
            f(s);
            if s.state != prev {
                change = Some((s.state, prev));
            }
        });
        if let Some((state, previous)) = change {
            let _ = self
                .notes
                .send(GuiderNotification::StateChanged { state, previous });
        }
    }

    fn notify(&self, n: GuiderNotification) {
        let _ = self.notes.send(n);
    }

    fn alert(&self, severity: AlertSeverity, msg: &str) {
        if severity != AlertSeverity::Info {
            let m = msg.to_owned();
            self.update(|s| s.last_error = Some(m));
        }
        self.notify(GuiderNotification::Alert(GuiderAlert {
            time: Timestamp::now(),
            severity,
            code: 0,
            code_name: None,
            title: msg.to_owned(),
            explanation: None,
            fix: None,
            detail: None,
        }));
    }

    fn set_disconnected(&self, reason: Option<&str>) {
        self.update(|s| {
            s.state = GuiderState::Disconnected;
            s.connected = false;
            s.settling = false;
            s.settle = None;
            s.pixel_scale_arcsec = None;
            s.star = None;
            if let Some(r) = reason {
                s.last_error = Some(r.to_owned());
            }
        });
    }

    async fn refresh_calibration(&self) {
        let scale = self.status.borrow().pixel_scale_arcsec;
        match self
            .client
            .get_calibration_data(ferrosky_proto::phd2::Phd2CalibrationTarget::Mount)
            .await
        {
            Ok(d) => *self.calibration.lock() = Some(calibration_info(&d, scale)),
            Err(e) => tracing::debug!(error = %e, "PHD2 calibration data unavailable"),
        }
    }

    fn spawn_refresh_calibration(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            if let Some(g) = weak.upgrade() {
                g.refresh_calibration().await;
            }
        });
    }

    fn spawn_refresh_pixel_scale(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let Some(g) = weak.upgrade() else { return };
            if let Ok(scale) = g.client.get_pixel_scale().await {
                g.update(|s| s.pixel_scale_arcsec = scale);
            }
        });
    }

    fn set_state(&self, state: GuiderState) {
        self.update(|s| s.state = state);
    }

    fn push_step(&self, e: &GuideStepEvent) {
        let (settling, scale, lock) = {
            let s = self.status.borrow();
            (s.settling, s.pixel_scale_arcsec, s.lock_position)
        };
        let rec = {
            let mut st = self.steps.lock();
            st.next_seq += 1;
            let rec = GuideStepRecord {
                seq: st.next_seq,
                time: Timestamp::now(),
                elapsed_s: e.time,
                frame: e.frame,
                dx: e.dx,
                dy: e.dy,
                ra_distance_raw: e.ra_distance_raw,
                dec_distance_raw: e.dec_distance_raw,
                pixel_scale_arcsec: scale,
                ra_distance_guide: e.ra_distance_guide,
                dec_distance_guide: e.dec_distance_guide,
                ra_direction: direction(e.ra_direction.as_deref()),
                ra_duration_ms: ms(e.ra_duration),
                ra_limited: e.ra_limited,
                dec_direction: direction(e.dec_direction.as_deref()),
                dec_duration_ms: ms(e.dec_duration),
                dec_limited: e.dec_limited,
                star_mass: e.star_mass,
                snr: e.snr,
                hfd: e.hfd,
                stars_used: 1,
                settling,
                error_code: (e.error_code != 0).then_some(e.error_code),
                timing: None,
            };
            if st.ring.len() >= STEP_RING {
                st.ring.pop_front();
            }
            st.ring.push_back(rec.clone());
            rec
        };
        let history = self.cfg.lock().rms_history.max(1);
        let (rms, rms_samples) = {
            let st = self.steps.lock();
            let run_start = st.run_start_seq;
            let recent: Vec<&GuideStepRecord> = st
                .ring
                .iter()
                .rev()
                .take_while(|r| r.seq >= run_start)
                .take(history)
                .collect();
            let samples = u32::try_from(recent.len()).unwrap_or(u32::MAX);
            (rms_of(recent, scale), samples)
        };
        let star = StarInfo {
            x: lock.map_or(0.0, |l| l.x) + e.dx,
            y: lock.map_or(0.0, |l| l.y) + e.dy,
            snr: e.snr,
            mass: e.star_mass,
            hfd: e.hfd,
            is_primary: true,
            used: true,
            weight: 1.0,
            reject_reason: None,
        };
        self.update(|s| {
            if !matches!(s.state, GuiderState::Paused) {
                s.state = GuiderState::Guiding;
            }
            s.frame_number = e.frame;
            s.rms = rms;
            s.rms_samples = rms_samples;
            s.star = Some(star);
            s.stars_used = 1;
        });
        self.notify(GuiderNotification::Step(rec));
    }

    /// Show a settle that was asked for after `mark`, unless PHD2 has already ended it: then
    /// nothing would end it again, and the next command would wait for it.
    fn settle_expected(&self, mark: u64) {
        let signal = self.settle.borrow();
        if signal.done == mark {
            self.update(|s| s.settling = true);
        }
    }

    fn settle_done(&self, d: &SettleDoneEvent) {
        let duration = self
            .settle_started
            .lock()
            .take()
            .map_or(0.0, |t| t.elapsed().as_secs_f64());
        let report = SettleReport {
            success: d.status == 0,
            error: d.error.clone().filter(|e| !e.is_empty()),
            total_frames: d.total_frames,
            dropped_frames: d.dropped_frames,
            duration_s: duration,
        };
        if let Some(e) = &report.error {
            tracing::error!("PHD2 settle error: {e}");
            self.alert(AlertSeverity::Warning, &format!("PHD2: {e}"));
        }
        self.settle.send_modify(|signal| {
            signal.done += 1;
            signal.last = Some(report.clone());
            // Together with the count, see `settle_expected`.
            self.update(|s| {
                s.settling = false;
                s.settle = None;
            });
        });
        self.notify(GuiderNotification::SettleDone(report));
    }

    fn star_lost(&self, e: &StarLostEvent) {
        tracing::debug!("PHD2 star lost: {}", e.status);
        self.update(|s| {
            s.state = GuiderState::LostLock;
            s.star = None;
        });
        self.notify(GuiderNotification::StarLost(crate::StarLostInfo {
            time: Timestamp::now(),
            frame: e.frame,
            star_mass: e.star_mass,
            snr: e.snr,
            avg_dist: e.avg_dist,
            error_code: e.error_code,
            status: e.status.clone(),
        }));
    }

    /// PINS `ProcessEvent`.
    #[allow(clippy::too_many_lines)]
    fn handle(self: &Arc<Self>, ev: Phd2ClientEvent) {
        let msg = match ev {
            Phd2ClientEvent::Connected => return,
            Phd2ClientEvent::Disconnected { reason } => {
                if reason == "disconnected by client" {
                    self.set_disconnected(None);
                } else {
                    self.alert(AlertSeverity::Critical, &reason);
                    self.set_disconnected(Some(&reason));
                }
                // Fail running settle waits.
                *self.settle_started.lock() = None;
                return;
            }
            Phd2ClientEvent::Event(m) => m,
        };
        match msg.event {
            Phd2Event::Version(_)
            | Phd2Event::StartGuiding
            | Phd2Event::GuidingStopped
            | Phd2Event::Unknown(_) => {
                if matches!(msg.event, Phd2Event::StartGuiding) {
                    let mut st = self.steps.lock();
                    st.run_start_seq = st.next_seq + 1;
                    drop(st);
                    self.set_state(GuiderState::Guiding);
                }
            }
            Phd2Event::AppState(a) => {
                if let Some(s) = Phd2AppState::parse(&a.state) {
                    self.set_state(s.to_guider_state());
                }
            }
            Phd2Event::GuideStep(step) => {
                self.client.set_cached_app_state(Phd2AppState::Guiding);
                self.push_step(&step);
            }
            Phd2Event::GuidingDithered(d) => {
                self.notify(GuiderNotification::Dithered { dx: d.dx, dy: d.dy });
            }
            Phd2Event::SettleBegin => {
                *self.settle_started.lock() = Some(Instant::now());
                self.update(|s| s.settling = true);
                self.notify(GuiderNotification::SettleBegin {
                    time: Timestamp::now(),
                });
            }
            Phd2Event::Settling(s) => {
                self.settle_started.lock().get_or_insert_with(Instant::now);
                let p = SettleProgress {
                    distance_px: s.distance,
                    time_s: s.time,
                    settle_time_s: s.settle_time,
                    star_locked: s.star_locked,
                };
                let pc = p.clone();
                self.update(|st| {
                    st.settling = true;
                    st.settle = Some(pc);
                });
                self.notify(GuiderNotification::SettleProgress(p));
            }
            Phd2Event::SettleDone(d) => self.settle_done(&d),
            Phd2Event::Paused => {
                self.client.set_cached_app_state(Phd2AppState::Paused);
                self.set_state(GuiderState::Paused);
            }
            Phd2Event::Resumed => {
                if self.status.borrow().state == GuiderState::Paused {
                    self.client.set_cached_app_state(Phd2AppState::Guiding);
                    self.set_state(GuiderState::Guiding);
                }
            }
            Phd2Event::StartCalibration(_) => {
                self.client.set_cached_app_state(Phd2AppState::Calibrating);
                self.set_state(GuiderState::Calibrating);
                self.notify(GuiderNotification::CalibrationStarted {
                    time: Timestamp::now(),
                });
            }
            Phd2Event::Calibrating(c) => {
                let direction = direction(Some(c.dir.as_str())).unwrap_or(PulseDirection::West);
                self.notify(GuiderNotification::CalibrationStep {
                    phase: c.dir.to_lowercase(),
                    point: CalibrationPoint {
                        direction,
                        step: c.step,
                        x: c.pos.first().copied().unwrap_or(c.dx),
                        y: c.pos.get(1).copied().unwrap_or(c.dy),
                    },
                });
            }
            Phd2Event::CalibrationComplete(_) => {
                self.update(|s| s.calibrated = true);
                let weak = Arc::downgrade(self);
                tokio::spawn(async move {
                    let Some(g) = weak.upgrade() else { return };
                    g.refresh_calibration().await;
                    let info = g.calibration.lock().clone();
                    if let Some(info) = info {
                        g.notify(GuiderNotification::CalibrationComplete(info));
                    }
                });
            }
            Phd2Event::CalibrationFailed(f) => {
                self.update(|s| s.last_error = Some(f.reason.clone()));
                self.notify(GuiderNotification::CalibrationFailed { reason: f.reason });
            }
            Phd2Event::CalibrationDataFlipped(_) => self.spawn_refresh_calibration(),
            Phd2Event::LoopingExposures(l) => {
                self.update(|s| {
                    s.frame_number = l.frame;
                    if s.state != GuiderState::Selected {
                        s.state = GuiderState::Looping;
                    }
                });
            }
            Phd2Event::LoopingExposuresStopped => {
                self.client.set_cached_app_state(Phd2AppState::Stopped);
                self.set_state(GuiderState::Stopped);
            }
            Phd2Event::StarSelected(p) => {
                tracing::debug!("PHD2 star selected");
                self.update(|s| {
                    if matches!(s.state, GuiderState::Looping | GuiderState::Stopped) {
                        s.state = GuiderState::Selected;
                    }
                    s.star = Some(StarInfo {
                        x: p.x,
                        y: p.y,
                        snr: 0.0,
                        mass: 0.0,
                        hfd: 0.0,
                        is_primary: true,
                        used: true,
                        weight: 1.0,
                        reject_reason: None,
                    });
                });
            }
            Phd2Event::StarLost(e) => {
                self.client.set_cached_app_state(Phd2AppState::LostLock);
                self.star_lost(&e);
            }
            Phd2Event::LockPositionSet(p) => {
                self.update(|s| s.lock_position = Some(LockPosition { x: p.x, y: p.y }));
            }
            Phd2Event::LockPositionLost => {
                // PINS maps this to LostLock; only meaningful while guiding.
                self.update(|s| {
                    s.lock_position = None;
                    if s.state.is_guiding() {
                        s.state = GuiderState::LostLock;
                    } else if s.state == GuiderState::Selected {
                        s.state = GuiderState::Looping;
                    }
                });
            }
            Phd2Event::ConfigurationChange => {
                if self.status.borrow().connected {
                    self.update(|status| status.pixel_scale_arcsec = None);
                    self.spawn_refresh_pixel_scale();
                }
            }
            Phd2Event::Alert(a) => {
                let severity = match a.kind.as_str() {
                    "error" => AlertSeverity::Critical,
                    "warning" => AlertSeverity::Warning,
                    _ => AlertSeverity::Info,
                };
                tracing::warn!("PHD2 alert ({}): {}", a.kind, a.msg);
                self.alert(severity, &format!("PHD2: {}", a.msg));
            }
        }
    }
}

impl Guider for Phd2Guider {
    fn source(&self) -> GuiderSource {
        GuiderSource::Phd2
    }

    fn status(&self) -> watch::Receiver<GuiderStatus> {
        self.inner.status.subscribe()
    }

    fn notifications(&self) -> broadcast::Receiver<GuiderNotification> {
        self.inner.notes.subscribe()
    }

    fn connect<'a>(&'a self, ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), GuiderError>> {
        Box::pin(async move {
            let res = tokio::select! {
                () = ct.cancelled() => Err(GuiderError::Cancelled),
                r = self.connect_impl() => r,
            };
            if let Err(e) = &res {
                self.inner.client.disconnect().await;
                self.inner.set_disconnected(Some(&e.to_string()));
            }
            res
        })
    }

    /// Stops exposures, closes the connection and shuts down a PHD2 this guider launched.
    fn disconnect(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.disconnect_with(true))
    }

    fn start_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async move {
            self.ensure_connected()?;
            self.inner.client.loop_exposures().await?;
            Ok(())
        })
    }

    fn stop_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.stop_guiding_impl())
    }

    fn auto_select_star(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.auto_select_impl())
    }

    fn select_star(&self, x: f64, y: f64) -> BoxFuture<'_, Result<StarSelection, GuiderError>> {
        Box::pin(self.select_star_impl(x, y))
    }

    fn start_guiding<'a>(
        &'a self,
        force_calibration: bool,
        settle: SettleSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        Box::pin(self.start_guiding_impl(force_calibration, settle, ct))
    }

    fn stop_guiding(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.stop_guiding_impl())
    }

    fn set_paused(&self, paused: bool) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.set_paused_impl(paused))
    }

    fn dither<'a>(
        &'a self,
        d: DitherSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        Box::pin(self.dither_impl(d, ct))
    }

    fn clear_calibration(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.clear_calibration_impl())
    }

    fn calibration(&self) -> Option<CalibrationInfo> {
        self.inner.calibration.lock().clone()
    }

    fn steps_after(&self, seq: u64, limit: usize) -> Vec<GuideStepRecord> {
        let st = self.inner.steps.lock();
        st.ring
            .iter()
            .filter(|r| r.seq > seq)
            .take(limit)
            .cloned()
            .collect()
    }

    fn rms_window(&self, from: Timestamp, to: Timestamp) -> Option<RmsMeta> {
        let scale = self.inner.status.borrow().pixel_scale_arcsec;
        let st = self.inner.steps.lock();
        rms_of(
            st.ring.iter().filter(|r| r.time >= from && r.time <= to),
            scale,
        )
    }

    fn latest_frame(&self) -> Option<GuideFrameSnapshot> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(seq: u64, ra: f64, dec: f64) -> GuideStepRecord {
        GuideStepRecord {
            seq,
            time: Timestamp::now(),
            elapsed_s: 0.0,
            frame: seq,
            dx: 0.0,
            dy: 0.0,
            ra_distance_raw: ra,
            dec_distance_raw: dec,
            pixel_scale_arcsec: None,
            ra_distance_guide: 0.0,
            dec_distance_guide: 0.0,
            ra_direction: None,
            ra_duration_ms: 0,
            ra_limited: false,
            dec_direction: None,
            dec_duration_ms: 0,
            dec_limited: false,
            star_mass: 0.0,
            snr: 0.0,
            hfd: 0.0,
            stars_used: 1,
            settling: false,
            error_code: None,
            timing: None,
        }
    }

    #[test]
    fn rms_is_population_std_dev() {
        let steps = [step(1, 1.0, 0.0), step(2, -1.0, 0.0)];
        let r = rms_of(&steps, Some(2.0)).unwrap();
        assert!((r.ra_px - 1.0).abs() < 1e-12);
        assert!(r.dec_px.abs() < 1e-12);
        assert!((r.total_arcsec - 2.0).abs() < 1e-12);
        assert!((r.peak_ra - 1.0).abs() < 1e-12);
        assert!(rms_of(&[], None).is_none());
    }

    #[test]
    fn a_settle_that_ends_at_once_does_not_stay_open() {
        let guider = Phd2Guider::new(Phd2GuiderConfig::default());
        let inner = &guider.inner;
        let settling = || inner.status.borrow().settling;
        let done = SettleDoneEvent {
            status: 0,
            error: None,
            total_frames: 5,
            dropped_frames: 0,
        };
        let mark = guider.settle_mark();
        inner.settle_expected(mark);
        assert!(settling());
        inner.settle_done(&done);
        assert!(!settling());
        // PHD2 was faster than the answer to the command.
        let mark = guider.settle_mark();
        inner.settle_done(&done);
        inner.settle_expected(mark);
        assert!(!settling());
    }

    #[test]
    fn roi_matches_nina() {
        assert_eq!(roi_for(1280, 960, 50), [320, 240, 640, 480]);
    }

    #[test]
    fn rpc_error_response() {
        let v = serde_json::json!({"jsonrpc":"2.0","error":{"code":1,"message":"no star"},"id":3});
        assert_eq!(
            parse_response(&v),
            Err(Phd2Error::Rpc {
                code: 1,
                message: "no star".into()
            })
        );
        let ok = serde_json::json!({"jsonrpc":"2.0","result":0,"id":3});
        assert_eq!(parse_response(&ok), Ok(serde_json::json!(0)));
    }

    #[test]
    fn calibration_orthogonality() {
        let d = Phd2CalibrationData {
            x_angle: Some(10.0),
            y_angle: Some(-82.0),
            ..Phd2CalibrationData::default()
        };
        let c = calibration_info(&d, Some(1.5));
        assert!((c.orthogonality_error_deg - 2.0).abs() < 1e-9);
    }
}
