// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! WebSocket event stream with automatic reconnect and `resumeAfter` replay.

use crate::{Client, ClientError};
use ferrosky_proto::{
    ClientMsg, EventFrame, HelloMsg, MountJogMsg, PingMsg, PulseDirectionDto, ServerControl,
    SubscribeMsg,
};
use futures::{SinkExt, Stream, StreamExt};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{
    Connector as TlsConnector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
};

const SUBPROTOCOL: &str = "ferrosky.v1";
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(15);
const DEAD_AFTER: Duration = Duration::from_secs(45);
const BACKOFF_MIN: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(5);
const QUEUE: usize = 1024;
/// Commands waiting for the socket task. A full queue drops the newest command: a jog is
/// repeated every few hundred milliseconds, and a stop is retried by the caller.
const COMMANDS: usize = 8;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// One item of an [`EventStream`].
#[derive(Clone, Debug, PartialEq)]
pub enum StreamItem {
    /// A subscribed event.
    Event(EventFrame),
    /// Events `from..=to` were missed (journal too old, or this client lagged): re-read the
    /// snapshots you care about.
    Gap {
        /// First missing sequence.
        from: u64,
        /// Last missing sequence.
        to: u64,
    },
    /// The connection was re-established and the subscription renewed. When `session_changed`
    /// the daemon restarted: sequence numbers restarted and nothing was replayed, so re-read
    /// all state.
    Reconnected {
        /// The daemon's `sessionId` differs from the previous connection's.
        session_changed: bool,
    },
}

/// A live event stream. Reconnects on its own (exponential backoff, resuming after the last
/// seen `seq`); yields `Err` for non-fatal server `error` frames and, once, for a fatal failure
/// (e.g. the token was revoked), after which the stream ends. Dropping it closes the socket.
pub struct EventStream {
    rx: mpsc::Receiver<Result<StreamItem, ClientError>>,
    hello: HelloMsg,
    task: JoinHandle<()>,
    commands: mpsc::Sender<ClientMsg>,
    next_id: Arc<AtomicU64>,
}

/// A cloneable handle that sends commands over the socket of an [`EventStream`] without
/// waiting for the answer. Results are not reported; a refusal arrives on the stream as an
/// `Err(ClientError::Problem(..))` item. Commands sent while the socket reconnects are dropped.
#[derive(Clone)]
pub struct Commander {
    commands: mpsc::Sender<ClientMsg>,
    next_id: Arc<AtomicU64>,
}

impl Commander {
    /// Send `mount.jog`: move `direction` at `rate_deg_s` (0 stops). Repeat at least every
    /// second while the motion should continue; the daemon stops the axis after 1.5 s of silence.
    ///
    /// # Errors
    /// The command queue is full or the stream has ended.
    pub fn jog(&self, direction: PulseDirectionDto, rate_deg_s: f64) -> Result<(), ClientError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.commands
            .try_send(ClientMsg::MountJog(MountJogMsg {
                id: Some(format!("jog-{id}")),
                direction,
                rate_deg_s,
            }))
            .map_err(|e| ClientError::Ws(format!("command not sent: {e}")))
    }
}

impl EventStream {
    /// A handle for sending commands over this stream's socket.
    #[must_use]
    pub fn commander(&self) -> Commander {
        Commander {
            commands: self.commands.clone(),
            next_id: self.next_id.clone(),
        }
    }

    /// The `hello` frame of the first connection (server version, `lastSeq`, `sessionId`).
    #[must_use]
    pub fn hello(&self) -> &HelloMsg {
        &self.hello
    }
}

impl Stream for EventStream {
    type Item = Result<StreamItem, ClientError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

impl Drop for EventStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn ws_err(e: &tungstenite::Error) -> ClientError {
    ClientError::Ws(e.to_string())
}

/// Connection errors that retrying cannot fix.
fn fatal(e: &ClientError) -> bool {
    matches!(e, ClientError::Problem(_))
        || matches!(e, ClientError::Status { status, .. } if matches!(status, 401 | 403 | 404))
}

struct Connector {
    url: String,
    token: Option<String>,
    topics: Vec<String>,
    timeout: Duration,
    tls: Option<Arc<rustls::ClientConfig>>,
}

impl Connector {
    async fn connect(&self) -> Result<(Ws, HelloMsg), ClientError> {
        let mut req = self
            .url
            .as_str()
            .into_client_request()
            .map_err(|e| ws_err(&e))?;
        let h = req.headers_mut();
        h.insert(
            "Sec-WebSocket-Protocol",
            SUBPROTOCOL
                .parse()
                .map_err(|_| ClientError::Ws("bad subprotocol".into()))?,
        );
        if let Some(t) = &self.token {
            h.insert(
                "Authorization",
                format!("Bearer {t}")
                    .parse()
                    .map_err(|_| ClientError::Ws("token is not a valid header value".into()))?,
            );
        }
        let tls = self.tls.clone().map(TlsConnector::Rustls);
        let connection = tokio::time::timeout(
            self.timeout,
            connect_async_tls_with_config(req, None, false, tls),
        )
        .await
        .map_err(|_| ClientError::Timeout)?;
        let (mut ws, _) = match connection {
            Ok(ok) => ok,
            Err(tungstenite::Error::Http(resp)) => {
                let status = resp.status().as_u16();
                let body = resp.body().clone().unwrap_or_default();
                return Err(match serde_json::from_slice(&body) {
                    Ok(p) => ClientError::Problem(p),
                    Err(_) => ClientError::Status {
                        status,
                        body: String::from_utf8_lossy(&body).chars().take(512).collect(),
                    },
                });
            }
            Err(e) => return Err(ws_err(&e)),
        };
        let hello = tokio::time::timeout(HELLO_TIMEOUT, async {
            while let Some(m) = ws.next().await {
                match m.map_err(|e| ws_err(&e))? {
                    Message::Text(t) => {
                        return match serde_json::from_str::<ServerControl>(&t) {
                            Ok(ServerControl::Hello(h)) => Ok(h),
                            _ => Err(ClientError::Ws("first frame was not hello".into())),
                        };
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            Err(ClientError::Ws("closed before hello".into()))
        })
        .await
        .map_err(|_| ClientError::Ws("timed out waiting for hello".into()))??;
        Ok((ws, hello))
    }

    async fn subscribe(&self, ws: &mut Ws, resume_after: Option<u64>) -> Result<(), ClientError> {
        let msg = ClientMsg::Subscribe(SubscribeMsg {
            id: Some("sub".into()),
            topics: self.topics.clone(),
            resume_after,
        });
        let text = serde_json::to_string(&msg).map_err(|e| ClientError::Decode(e.to_string()))?;
        ws.send(Message::text(text)).await.map_err(|e| ws_err(&e))
    }
}

/// Why a connection stopped being pumped.
enum Ended {
    /// The consumer dropped the stream.
    Dropped,
    /// The socket died; reconnect.
    Lost,
}

type Tx = mpsc::Sender<Result<StreamItem, ClientError>>;

async fn pump(
    ws: Ws,
    tx: &Tx,
    commands: &mut mpsc::Receiver<ClientMsg>,
    last_seq: &mut Option<u64>,
) -> Ended {
    let (mut sink, mut stream) = ws.split();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut last_rx = Instant::now();
    let mut n = 0u64;
    loop {
        tokio::select! {
            _ = ping.tick() => {
                if last_rx.elapsed() > DEAD_AFTER {
                    return Ended::Lost;
                }
                n += 1;
                let m = ClientMsg::Ping(PingMsg { id: Some(n.to_string()) });
                let Ok(text) = serde_json::to_string(&m) else { continue };
                if sink.send(Message::text(text)).await.is_err() {
                    return Ended::Lost;
                }
            }
            command = commands.recv() => {
                let Some(command) = command else { return Ended::Dropped };
                let Ok(text) = serde_json::to_string(&command) else { continue };
                if sink.send(Message::text(text)).await.is_err() {
                    return Ended::Lost;
                }
            }
            msg = stream.next() => {
                let Some(Ok(msg)) = msg else { return Ended::Lost };
                last_rx = Instant::now();
                let item = match msg {
                    Message::Text(t) => decode_frame(&t, last_seq),
                    Message::Close(_) => return Ended::Lost,
                    _ => None,
                };
                if let Some(item) = item
                    && tx.send(item).await.is_err()
                {
                    return Ended::Dropped;
                }
            }
        }
    }
}

/// Turn one text frame into a stream item, updating the resume cursor.
fn decode_frame(text: &str, last_seq: &mut Option<u64>) -> Option<Result<StreamItem, ClientError>> {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return Some(Err(ClientError::Decode(e.to_string()))),
    };
    if v.get("seq").is_some() {
        return match serde_json::from_value::<EventFrame>(v) {
            Ok(f) => {
                if last_seq.is_some_and(|s| f.seq <= s) {
                    return None; // duplicate of something already delivered
                }
                *last_seq = Some(f.seq);
                Some(Ok(StreamItem::Event(f)))
            }
            Err(e) => Some(Err(ClientError::Decode(e.to_string()))),
        };
    }
    match serde_json::from_value::<ServerControl>(v) {
        Ok(ServerControl::Gap(g)) => {
            *last_seq = Some(last_seq.unwrap_or(0).max(g.to));
            Some(Ok(StreamItem::Gap {
                from: g.from,
                to: g.to,
            }))
        }
        Ok(ServerControl::Error(e)) => Some(Err(ClientError::Problem(e.problem))),
        // hello/subscribed/pong/result need no action; unknown ops are ignored for forward
        // compatibility.
        _ => None,
    }
}

async fn run(
    conn: Connector,
    tx: Tx,
    mut commands: mpsc::Receiver<ClientMsg>,
    first: (Ws, HelloMsg),
    mut last_seq: Option<u64>,
) {
    let mut session = first.1.session_id;
    let mut next = Some(first);
    let mut reconnected = false;
    let mut session_changed = false;
    let mut backoff = BACKOFF_MIN;
    loop {
        let (mut ws, hello) = if let Some(c) = next.take() {
            c
        } else {
            match conn.connect().await {
                Ok(c) => c,
                Err(e) if fatal(&e) => {
                    let _ = tx.send(Err(e)).await;
                    return;
                }
                Err(_) => {
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(BACKOFF_MAX);
                    continue;
                }
            }
        };
        if hello.session_id != session {
            // Daemon restarted: sequence numbers are meaningless now.
            session = hello.session_id;
            last_seq = None;
            session_changed = true;
        }
        if conn.subscribe(&mut ws, last_seq).await.is_err() {
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(BACKOFF_MAX);
            reconnected = true;
            continue;
        }
        backoff = BACKOFF_MIN;
        if reconnected {
            let item = Ok(StreamItem::Reconnected { session_changed });
            if tx.send(item).await.is_err() {
                return;
            }
            session_changed = false;
        }
        reconnected = true;
        // Commands queued while the socket was down are stale: drop them.
        while commands.try_recv().is_ok() {}
        match pump(ws, &tx, &mut commands, &mut last_seq).await {
            Ended::Dropped => return,
            Ended::Lost => tokio::time::sleep(BACKOFF_MIN).await,
        }
    }
}

impl Client {
    /// Open the event stream, subscribed to `topics` (`*` suffix wildcards allowed). With
    /// `resume_after`, events with a greater `seq` are replayed first (a `Gap` item is yielded
    /// when the journal no longer reaches back that far). The first connection is made before
    /// returning, so authentication errors surface here.
    pub async fn events(
        &self,
        topics: &[&str],
        resume_after: Option<u64>,
    ) -> Result<EventStream, ClientError> {
        let mut url = self.inner.base.clone();
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme)
            .map_err(|()| ClientError::InvalidUrl("cannot derive websocket url".into()))?;
        let url = format!("{}/api/v1/ws", url.as_str().trim_end_matches('/'));
        let conn = Connector {
            url,
            token: self.inner.token.clone(),
            topics: topics.iter().map(|t| (*t).to_owned()).collect(),
            timeout: self.inner.timeout,
            tls: self.inner.websocket_tls.clone(),
        };
        let first = conn.connect().await?;
        let hello = first.1.clone();
        let (tx, rx) = mpsc::channel(QUEUE);
        let (commands, command_rx) = mpsc::channel(COMMANDS);
        let task = tokio::spawn(run(conn, tx, command_rx, first, resume_after));
        Ok(EventStream {
            rx,
            hello,
            task,
            commands,
            next_id: Arc::new(AtomicU64::new(1)),
        })
    }
}
