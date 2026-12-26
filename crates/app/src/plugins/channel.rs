// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The plugin channel (T167): a Unix domain socket or a Windows named pipe carrying
//! length-prefixed JSON frames (see [`ferrosky_proto::plugin`]).
//!
//! The daemon listens on one address per plugin and accepts exactly one connection per run. After
//! the handshake a [`Channel`] handle sends daemon messages and matches answers to requests by
//! correlation id; a session task reads plugin messages until the connection closes.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_proto::plugin::{
    CancelInstruction, DaemonMessage, EvaluateTrigger, FEATURE_SAVE_SETTINGS, Hello,
    InstructionProgress, InstructionResult, MAX_FRAME_LEN, PLUGIN_PROTOCOL, PluginMessage,
    ProxyRequest, ProxyResponse, Refused, RunInstruction, SettingsChanged, TriggerResult, Welcome,
};
use parking_lot::Mutex;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

/// Messages queued for sending before [`Channel::send`] waits.
const OUT_QUEUE: usize = 64;
/// Most concurrently pending requests on one channel.
pub const MAX_PENDING: usize = 256;

/// A bidirectional byte stream (socket or pipe).
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Stream for T {}

/// Why a channel operation failed.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    /// Socket or pipe failure.
    #[error("channel i/o: {0}")]
    Io(#[from] io::Error),
    /// A frame exceeded [`MAX_FRAME_LEN`].
    #[error("frame of {0} bytes exceeds the limit of {MAX_FRAME_LEN}")]
    TooLarge(usize),
    /// A frame was not a valid message.
    #[error("malformed message: {0}")]
    Malformed(String),
    /// The connection closed.
    #[error("the plugin channel is closed")]
    Closed,
    /// No answer in time.
    #[error("the plugin did not answer in time")]
    Timeout,
    /// Too many requests are pending.
    #[error("too many pending requests")]
    Overloaded,
    /// The handshake was invalid or refused.
    #[error("handshake refused: {0}")]
    Refused(String),
}

/// The channel address for a plugin: a socket path on Unix, a pipe name on Windows.
#[must_use]
pub fn address(runtime_dir: &Path, instance: &str, id: &str) -> String {
    #[cfg(windows)]
    {
        let _ = runtime_dir;
        format!(r"\\.\pipe\ferrosky-{instance}-plugin-{id}")
    }
    #[cfg(not(windows))]
    {
        let _ = instance;
        runtime_dir
            .join("plugins")
            .join(format!("{id}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

/// A bound listener that accepts a single plugin connection.
pub struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(unix)]
    path: std::path::PathBuf,
    #[cfg(windows)]
    inner: tokio::net::windows::named_pipe::NamedPipeServer,
}

impl Listener {
    /// Bind `address` (from [`address`]). On Unix a stale socket file is replaced and the
    /// directory is created with mode 0700.
    pub fn bind(address: &str) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            let path = std::path::PathBuf::from(address);
            if let Some(dir) = path.parent() {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(dir)?;
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            let inner = tokio::net::UnixListener::bind(&path)?;
            Ok(Self { inner, path })
        }
        #[cfg(windows)]
        {
            let inner = tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(true)
                .max_instances(1)
                .reject_remote_clients(true)
                .create(address)?;
            Ok(Self { inner })
        }
    }

    /// Wait for the plugin to connect.
    pub async fn accept(self) -> io::Result<Box<dyn Stream>> {
        #[cfg(unix)]
        {
            let (stream, _) = self.inner.accept().await?;
            // The connection stays open; nobody else may connect later.
            let _ = std::fs::remove_file(&self.path);
            Ok(Box::new(stream))
        }
        #[cfg(windows)]
        {
            self.inner.connect().await?;
            Ok(Box::new(self.inner))
        }
    }
}

#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Connect to a channel address (the plugin side; used by test plugins and the SDK).
#[cfg_attr(
    windows,
    allow(clippy::unused_async, reason = "Unix connects asynchronously")
)]
pub async fn connect(address: &str) -> io::Result<Box<dyn Stream>> {
    #[cfg(unix)]
    {
        Ok(Box::new(tokio::net::UnixStream::connect(address).await?))
    }
    #[cfg(windows)]
    {
        Ok(Box::new(
            tokio::net::windows::named_pipe::ClientOptions::new().open(address)?,
        ))
    }
}

/// Read one frame. `Ok(None)` at a clean end of stream between frames.
pub async fn read_frame<R: AsyncRead + Unpin + ?Sized>(
    r: &mut R,
) -> Result<Option<Vec<u8>>, ChannelError> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME_LEN {
        return Err(ChannelError::TooLarge(len));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(Some(buf))
}

/// Write one frame.
pub async fn write_frame<W: AsyncWrite + Unpin + ?Sized>(
    w: &mut W,
    bytes: &[u8],
) -> Result<(), ChannelError> {
    if bytes.len() > MAX_FRAME_LEN {
        return Err(ChannelError::TooLarge(bytes.len()));
    }
    let len = u32::try_from(bytes.len()).map_err(|_| ChannelError::TooLarge(bytes.len()))?;
    w.write_all(&len.to_le_bytes()).await?;
    w.write_all(bytes).await?;
    w.flush().await?;
    Ok(())
}

/// Read and decode one message. `Ok(None)` at a clean end of stream.
pub async fn read_message<T: DeserializeOwned, R: AsyncRead + Unpin + ?Sized>(
    r: &mut R,
) -> Result<Option<T>, ChannelError> {
    match read_frame(r).await? {
        None => Ok(None),
        Some(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| ChannelError::Malformed(e.to_string())),
    }
}

/// Encode and write one message.
pub async fn write_message<T: Serialize, W: AsyncWrite + Unpin + ?Sized>(
    w: &mut W,
    msg: &T,
) -> Result<(), ChannelError> {
    let bytes = serde_json::to_vec(msg).map_err(|e| ChannelError::Malformed(e.to_string()))?;
    write_frame(w, &bytes).await
}

/// What the daemon expects in the plugin's `hello`.
pub(crate) struct Expected<'a> {
    pub id: &'a str,
    pub version: &'a str,
    pub heartbeat: Duration,
}

/// Run the daemon side of the handshake: read `hello`, check it, answer `welcome` or `refused`.
pub(crate) async fn handshake(
    stream: &mut Box<dyn Stream>,
    expected: &Expected<'_>,
    timeout: Duration,
) -> Result<Hello, ChannelError> {
    let first = tokio::time::timeout(timeout, read_message::<PluginMessage, _>(stream))
        .await
        .map_err(|_| ChannelError::Timeout)??;
    let refuse = |reason: &str, message: String| {
        (
            DaemonMessage::Refused(Refused {
                reason: reason.to_owned(),
                message: message.clone(),
            }),
            message,
        )
    };
    let hello = match first {
        None => return Err(ChannelError::Closed),
        Some(PluginMessage::Hello(h)) => h,
        Some(_) => {
            let (msg, text) = refuse("plugin-incompatible", "expected hello".into());
            let _ = write_message(stream, &msg).await;
            return Err(ChannelError::Refused(text));
        }
    };
    let problem = if hello.protocol != PLUGIN_PROTOCOL {
        Some(refuse(
            "plugin-incompatible",
            format!(
                "plugin speaks protocol {}, the daemon speaks {PLUGIN_PROTOCOL}",
                hello.protocol
            ),
        ))
    } else if hello.manifest_id != expected.id || hello.version != expected.version {
        Some(refuse(
            "plugin-unknown",
            format!(
                "plugin introduced itself as {} {}, expected {} {}",
                hello.manifest_id, hello.version, expected.id, expected.version
            ),
        ))
    } else {
        None
    };
    if let Some((msg, text)) = problem {
        let _ = write_message(stream, &msg).await;
        return Err(ChannelError::Refused(text));
    }
    let heartbeat_ms = u64::try_from(expected.heartbeat.as_millis()).unwrap_or(u64::MAX);
    write_message(
        stream,
        &DaemonMessage::Welcome(Welcome {
            protocol: PLUGIN_PROTOCOL,
            heartbeat_ms,
            daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
            features: vec![FEATURE_SAVE_SETTINGS.to_owned()],
        }),
    )
    .await?;
    Ok(hello)
}

/// Update of a running instruction.
#[derive(Clone, Debug, PartialEq)]
pub enum InstructionUpdate {
    /// Progress report.
    Progress(InstructionProgress),
    /// Final result; no further updates follow.
    Result(InstructionResult),
}

enum Pending {
    Request(oneshot::Sender<ProxyResponse>),
    Trigger(oneshot::Sender<TriggerResult>),
    Instruction(mpsc::Sender<InstructionUpdate>),
}

/// Daemon-side handle of a connected plugin channel. Cheap to share (`Arc`).
pub struct Channel {
    out: mpsc::Sender<DaemonMessage>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_id: AtomicU64,
    closed: CancellationToken,
    request_timeout: Duration,
    registered: Mutex<Option<ferrosky_proto::plugin::Register>>,
    /// The settings the plugin received last. Held while sending, so an older value never
    /// overtakes a newer one.
    settings: tokio::sync::Mutex<Option<serde_json::Value>>,
}

/// Forgets a pending request when its caller stops waiting.
struct PendingGuard<'a> {
    channel: &'a Channel,
    id: u64,
    armed: bool,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.channel.pending.lock().remove(&self.id);
        }
    }
}

/// A running plugin instruction. Dropping it before its result asks the plugin to cancel.
pub struct InstructionRun {
    channel: Arc<Channel>,
    id: u64,
    updates: mpsc::Receiver<InstructionUpdate>,
    settled: bool,
}

impl InstructionRun {
    /// The next update. `None` when the channel closed without a result.
    pub async fn next(&mut self) -> Option<InstructionUpdate> {
        let update = self.updates.recv().await;
        if !matches!(update, Some(InstructionUpdate::Progress(_))) {
            self.settled = true;
        }
        update
    }

    /// Ask the plugin to cancel; its result follows through [`Self::next`]. Never waits: a
    /// plugin whose queue is full does not read its channel and will not answer either.
    pub fn cancel(&mut self) {
        // The drop does not have to ask again.
        self.settled = true;
        let msg = DaemonMessage::CancelInstruction(CancelInstruction { id: self.id });
        if self.channel.out.try_send(msg).is_err() {
            tracing::debug!(id = self.id, "cancelInstruction could not be queued");
        }
    }
}

impl Drop for InstructionRun {
    fn drop(&mut self) {
        self.channel.pending.lock().remove(&self.id);
        if !self.settled {
            self.cancel();
        }
    }
}

/// Messages of the plugin that the channel does not answer itself (`register`, `health`,
/// `event`, `openFrameStream`, `closeFrameStream`).
pub(crate) type Inbound = mpsc::Sender<PluginMessage>;

impl Channel {
    /// Start the session on a stream after a successful handshake. Plugin messages that are not
    /// answers go to `inbound`. The returned token is cancelled when the connection ends.
    pub(crate) fn start(
        stream: Box<dyn Stream>,
        request_timeout: Duration,
        inbound: Inbound,
    ) -> Arc<Self> {
        let (out_tx, mut out_rx) = mpsc::channel::<DaemonMessage>(OUT_QUEUE);
        let closed = CancellationToken::new();
        let channel = Arc::new(Self {
            out: out_tx,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: closed.clone(),
            request_timeout,
            registered: Mutex::new(None),
            settings: tokio::sync::Mutex::new(None),
        });
        let (mut rd, mut wr) = tokio::io::split(stream);
        let stop = closed.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = stop.cancelled() => break,
                    msg = out_rx.recv() => match msg {
                        Some(msg) => {
                            if let Err(error) = write_message(&mut wr, &msg).await {
                                tracing::debug!(%error, "plugin channel write failed");
                                break;
                            }
                        }
                        None => break,
                    },
                }
            }
            stop.cancel();
            let _ = wr.shutdown().await;
        });
        let reader = channel.clone();
        tokio::spawn(async move {
            loop {
                let msg = tokio::select! {
                    () = reader.closed.cancelled() => break,
                    msg = read_message::<PluginMessage, _>(&mut rd) => msg,
                };
                match msg {
                    Ok(Some(msg)) => {
                        if let Some(other) = reader.dispatch(msg)
                            && inbound.try_send(other).is_err()
                        {
                            tracing::debug!("plugin inbound queue full; message dropped");
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        tracing::debug!(%error, "plugin channel read failed");
                        break;
                    }
                }
            }
            reader.close();
        });
        channel
    }

    /// Route answers to their pending requests; return other messages.
    fn dispatch(&self, msg: PluginMessage) -> Option<PluginMessage> {
        if let PluginMessage::Register(r) = &msg {
            // Stored here, in read order, so an answer that follows is never seen first.
            *self.registered.lock() = Some(r.clone());
        }
        let mut pending = self.pending.lock();
        match msg {
            PluginMessage::Response(r) => {
                if let Some(Pending::Request(tx)) = pending.remove(&r.id) {
                    let _ = tx.send(r);
                }
                None
            }
            PluginMessage::TriggerResult(r) => {
                if let Some(Pending::Trigger(tx)) = pending.remove(&r.id) {
                    let _ = tx.send(r);
                }
                None
            }
            PluginMessage::InstructionProgress(p) => {
                // The last slot stays free, so a flood of progress never displaces the result.
                if let Some(Pending::Instruction(tx)) = pending.get(&p.id)
                    && tx.capacity() > 1
                {
                    let _ = tx.try_send(InstructionUpdate::Progress(p));
                }
                None
            }
            PluginMessage::InstructionResult(r) => {
                if let Some(Pending::Instruction(tx)) = pending.remove(&r.id) {
                    let _ = tx.try_send(InstructionUpdate::Result(r));
                }
                None
            }
            other => Some(other),
        }
    }

    /// Close the channel: pending requests fail with [`ChannelError::Closed`].
    pub fn close(&self) {
        self.closed.cancel();
        self.pending.lock().clear();
    }

    /// The extensions from the plugin's last `register` on this connection.
    #[must_use]
    pub fn registered(&self) -> Option<ferrosky_proto::plugin::Register> {
        self.registered.lock().clone()
    }

    /// True once the connection has ended.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
    }

    /// Completes when the connection ends.
    pub async fn closed(&self) {
        self.closed.cancelled().await;
    }

    /// Send a message that needs no answer (`settingsChanged`, `frameStreamOffer`, `shutdown`).
    pub async fn send(&self, msg: DaemonMessage) -> Result<(), ChannelError> {
        if self.is_closed() {
            return Err(ChannelError::Closed);
        }
        tokio::select! {
            r = self.out.send(msg) => r.map_err(|_| ChannelError::Closed),
            () = self.closed.cancelled() => Err(ChannelError::Closed),
        }
    }

    fn register(&self, p: Pending) -> Result<PendingGuard<'_>, ChannelError> {
        let mut pending = self.pending.lock();
        // Under the lock: `close` clears the table after it set the flag.
        if self.is_closed() {
            return Err(ChannelError::Closed);
        }
        if pending.len() >= MAX_PENDING {
            return Err(ChannelError::Overloaded);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        pending.insert(id, p);
        Ok(PendingGuard {
            channel: self,
            id,
            armed: true,
        })
    }

    /// Refuse a message that does not fit a frame. The writer would close the channel on it.
    fn check_size(msg: &DaemonMessage) -> Result<(), ChannelError> {
        let len = serde_json::to_vec(msg)
            .map_err(|e| ChannelError::Malformed(e.to_string()))?
            .len();
        if len > MAX_FRAME_LEN {
            return Err(ChannelError::TooLarge(len));
        }
        Ok(())
    }

    /// Send a request and wait for its answer, together at most `timeout`.
    async fn exchange<T>(
        &self,
        msg: DaemonMessage,
        rx: oneshot::Receiver<T>,
        timeout: Duration,
    ) -> Result<T, ChannelError> {
        let answer = async {
            self.send(msg).await?;
            rx.await.map_err(|_| ChannelError::Closed)
        };
        tokio::select! {
            r = tokio::time::timeout(timeout, answer) => r.unwrap_or(Err(ChannelError::Timeout)),
            () = self.closed.cancelled() => Err(ChannelError::Closed),
        }
    }

    /// Proxy an HTTP request; `req.id` is replaced by a fresh correlation id. Times out after
    /// the request timeout (30 s by default).
    pub async fn request(&self, mut req: ProxyRequest) -> Result<ProxyResponse, ChannelError> {
        let (tx, rx) = oneshot::channel();
        let pending = self.register(Pending::Request(tx))?;
        req.id = pending.id;
        let msg = DaemonMessage::Request(req);
        Self::check_size(&msg)?;
        self.exchange(msg, rx, self.request_timeout).await
    }

    /// Ask a trigger whether it fires; fails with [`ChannelError::Timeout`] after `timeout`.
    /// A later answer is ignored.
    pub async fn evaluate_trigger(
        &self,
        kind: String,
        settings: serde_json::Value,
        context: serde_json::Value,
        timeout: Duration,
    ) -> Result<TriggerResult, ChannelError> {
        let (tx, rx) = oneshot::channel();
        let pending = self.register(Pending::Trigger(tx))?;
        let msg = DaemonMessage::EvaluateTrigger(EvaluateTrigger {
            id: pending.id,
            kind,
            settings,
            context,
        });
        Self::check_size(&msg)?;
        self.exchange(msg, rx, timeout).await
    }

    /// Start an instruction. Instructions have no timeout: the caller cancels the returned run
    /// or drops it.
    pub async fn run_instruction(
        self: &Arc<Self>,
        kind: String,
        settings: serde_json::Value,
        context: serde_json::Value,
    ) -> Result<InstructionRun, ChannelError> {
        let (tx, updates) = mpsc::channel(32);
        let mut pending = self.register(Pending::Instruction(tx))?;
        let msg = DaemonMessage::RunInstruction(RunInstruction {
            id: pending.id,
            kind,
            settings,
            context,
        });
        Self::check_size(&msg)?;
        self.send(msg).await?;
        pending.armed = false;
        Ok(InstructionRun {
            channel: Arc::clone(self),
            id: pending.id,
            updates,
            settled: false,
        })
    }

    /// Send the settings that `current` returns, unless the plugin has them already. `current`
    /// runs while no other settings message is on its way.
    pub(crate) async fn push_settings(
        &self,
        current: impl FnOnce() -> serde_json::Value,
    ) -> Result<(), ChannelError> {
        let mut last = self.settings.lock().await;
        let values = current();
        if last.as_ref() == Some(&values) {
            return Ok(());
        }
        let msg = DaemonMessage::SettingsChanged(SettingsChanged {
            values: values.clone(),
        });
        Self::check_size(&msg)?;
        self.send(msg).await?;
        *last = Some(values);
        Ok(())
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::plugin::{Health, PluginMessage};

    #[tokio::test]
    #[allow(clippy::many_single_char_names)]
    async fn frames_round_trip_and_limits() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        write_message(&mut a, &PluginMessage::Health(Health::default()))
            .await
            .unwrap();
        let m: PluginMessage = read_message(&mut b).await.unwrap().unwrap();
        assert_eq!(m, PluginMessage::Health(Health::default()));
        // An oversized length prefix is refused without allocating.
        a.write_all(&(u32::MAX).to_le_bytes()).await.unwrap();
        assert!(matches!(
            read_frame(&mut b).await,
            Err(ChannelError::TooLarge(_))
        ));
        drop(a);
        let (mut c, mut d) = tokio::io::duplex(64);
        drop(c.shutdown().await);
        drop(c);
        assert!(read_frame(&mut d).await.unwrap().is_none());
        let big = vec![b' '; MAX_FRAME_LEN + 1];
        let (mut e, _f) = tokio::io::duplex(64);
        assert!(matches!(
            write_frame(&mut e, &big).await,
            Err(ChannelError::TooLarge(_))
        ));
    }

    #[tokio::test]
    async fn handshake_checks_protocol_and_identity() {
        let expected = Expected {
            id: "demo-plugin",
            version: "1.0.0",
            heartbeat: Duration::from_secs(10),
        };
        for (protocol, id, ok) in [
            (PLUGIN_PROTOCOL, "demo-plugin", true),
            (PLUGIN_PROTOCOL + 1, "demo-plugin", false),
            (PLUGIN_PROTOCOL, "other-plugin", false),
        ] {
            let (daemon, mut plugin) = tokio::io::duplex(4096);
            let mut daemon: Box<dyn Stream> = Box::new(daemon);
            write_message(
                &mut plugin,
                &PluginMessage::Hello(Hello {
                    protocol,
                    manifest_id: id.into(),
                    version: "1.0.0".into(),
                }),
            )
            .await
            .unwrap();
            let r = handshake(&mut daemon, &expected, Duration::from_secs(5)).await;
            let answer: DaemonMessage = read_message(&mut plugin).await.unwrap().unwrap();
            if ok {
                assert!(r.is_ok());
                assert!(matches!(answer, DaemonMessage::Welcome(w) if w.heartbeat_ms == 10_000));
            } else {
                assert!(matches!(r, Err(ChannelError::Refused(_))));
                assert!(matches!(answer, DaemonMessage::Refused(_)));
            }
        }
    }

    #[tokio::test]
    async fn a_result_survives_a_flood_of_progress_and_a_drop_cancels() {
        let (daemon, plugin) = tokio::io::duplex(1 << 16);
        let (in_tx, _in_rx) = mpsc::channel(8);
        let ch = Channel::start(Box::new(daemon), Duration::from_secs(5), in_tx);
        let (mut prd, mut pwr) = tokio::io::split(plugin);
        let run = |ch: Arc<Channel>| async move {
            ch.run_instruction("a".into(), serde_json::json!({}), serde_json::json!({}))
                .await
                .unwrap()
        };
        let mut first = run(ch.clone()).await;
        let Some(DaemonMessage::RunInstruction(msg)) = read_message(&mut prd).await.unwrap() else {
            panic!("expected runInstruction")
        };
        for _ in 0..200 {
            let progress = InstructionProgress {
                id: msg.id,
                fraction: Some(0.5),
                message: None,
            };
            write_message(&mut pwr, &PluginMessage::InstructionProgress(progress))
                .await
                .unwrap();
        }
        let result = InstructionResult {
            id: msg.id,
            status: ferrosky_proto::plugin::InstructionStatus::Succeeded,
            message: None,
            data: serde_json::Value::Null,
        };
        write_message(&mut pwr, &PluginMessage::InstructionResult(result.clone()))
            .await
            .unwrap();
        // Read nothing before everything arrived: the entry leaves the table with the result.
        while !ch.pending.lock().is_empty() {
            tokio::task::yield_now().await;
        }
        let mut last = None;
        while let Some(update) = first.next().await {
            last = Some(update);
        }
        assert_eq!(last, Some(InstructionUpdate::Result(result)));
        drop(first);

        let second = run(ch.clone()).await;
        let id = second.id;
        drop(second);
        assert!(ch.pending.lock().is_empty());
        let _run: Option<DaemonMessage> = read_message(&mut prd).await.unwrap();
        let next: Option<DaemonMessage> = read_message(&mut prd).await.unwrap();
        assert_eq!(
            next,
            Some(DaemonMessage::CancelInstruction(CancelInstruction { id }))
        );
    }

    #[tokio::test]
    async fn oversized_and_abandoned_requests_leave_the_channel_usable() {
        let (daemon, _plugin) = tokio::io::duplex(1 << 16);
        let (in_tx, _in_rx) = mpsc::channel(8);
        let ch = Channel::start(Box::new(daemon), Duration::from_secs(5), in_tx);
        let big = serde_json::json!({"text": "x".repeat(MAX_FRAME_LEN)});
        let refused = ch
            .run_instruction("a".into(), big, serde_json::Value::Null)
            .await;
        assert!(matches!(refused, Err(ChannelError::TooLarge(_))));
        let slow = ch
            .evaluate_trigger(
                "t".into(),
                serde_json::Value::Null,
                serde_json::Value::Null,
                Duration::from_millis(20),
            )
            .await;
        assert!(matches!(slow, Err(ChannelError::Timeout)), "{slow:?}");
        assert!(ch.pending.lock().is_empty());
        assert!(!ch.is_closed());
    }

    #[tokio::test]
    async fn requests_match_by_id_and_fail_on_close() {
        let (daemon, plugin) = tokio::io::duplex(1 << 16);
        let (in_tx, _in_rx) = mpsc::channel(8);
        let ch = Channel::start(Box::new(daemon), Duration::from_secs(5), in_tx);
        let (mut prd, mut pwr) = tokio::io::split(plugin);
        // Plugin: answer two requests in reverse order, then close.
        let server = tokio::spawn(async move {
            let mut reqs = Vec::new();
            for _ in 0..2 {
                let m: DaemonMessage = read_message(&mut prd).await.unwrap().unwrap();
                let DaemonMessage::Request(r) = m else {
                    panic!("expected request")
                };
                reqs.push(r);
            }
            for r in reqs.iter().rev() {
                write_message(
                    &mut pwr,
                    &PluginMessage::Response(ProxyResponse {
                        id: r.id,
                        status: 200,
                        headers: std::collections::BTreeMap::new(),
                        body: Some(r.path.clone()),
                    }),
                )
                .await
                .unwrap();
            }
            // Read a third request and close without answering.
            let _: Option<DaemonMessage> = read_message(&mut prd).await.unwrap();
            drop(pwr);
            drop(prd);
        });
        let req = |path: &str| ProxyRequest {
            id: 0,
            method: "GET".into(),
            path: path.into(),
            query: None,
            headers: std::collections::BTreeMap::new(),
            body: None,
        };
        let (a, b) = tokio::join!(ch.request(req("/a")), ch.request(req("/b")));
        assert_eq!(a.unwrap().body.as_deref(), Some("/a"));
        assert_eq!(b.unwrap().body.as_deref(), Some("/b"));
        let c = ch.request(req("/c")).await;
        assert!(matches!(c, Err(ChannelError::Closed)), "{c:?}");
        server.await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), ch.closed())
            .await
            .unwrap();
    }
}
