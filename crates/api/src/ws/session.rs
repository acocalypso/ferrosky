// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! One WebSocket session: framing, subscriptions, replay, bounded outbox.

use crate::auth::{Access, Principal};
use crate::problem::ApiProblem;
use crate::ws::hub::{EventSource, TopicFilter, WsCommandHandler, command_scope};
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use ferrosky_proto::{
    API_VERSION, ClientCommand, ClientMsg, ErrorMsg, EventFrame, GapMsg, HelloMsg, PongMsg,
    ProblemCode, ResultMsg, ServerControl, SubscribedMsg,
};
use futures::{SinkExt, StreamExt};
use parking_lot::Mutex;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{Notify, broadcast};

/// Per-session limits.
#[derive(Clone, Copy, Debug)]
pub struct SessionConfig {
    /// Max queued live event frames (default 1024).
    pub queue_limit: usize,
    /// Max time to write one frame before closing with 1013 (default 15 s).
    pub send_timeout: Duration,
    /// How often the token of the session is checked again (default 2 s).
    pub access_check: Duration,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            queue_limit: 1024,
            send_timeout: Duration::from_secs(15),
            access_check: Duration::from_secs(2),
        }
    }
}

enum Item {
    Control(ServerControl),
    Frame {
        frame: EventFrame,
        key: Option<String>,
        live: bool,
    },
    Gap(u64, u64),
}

/// Bounded per-session send queue. State frames coalesce latest-wins per key; when the
/// live frame count would exceed the limit the backlog is dropped and a `gap` queued.
pub struct Outbox {
    items: VecDeque<Item>,
    live: usize,
    limit: usize,
}

impl Outbox {
    /// Empty outbox holding at most `limit` live frames.
    #[must_use]
    pub fn new(limit: usize) -> Self {
        Self {
            items: VecDeque::new(),
            live: 0,
            limit: limit.max(1),
        }
    }

    /// Queue a control frame (never dropped).
    pub fn push_control(&mut self, c: ServerControl) {
        self.items.push_back(Item::Control(c));
    }

    /// Queue a replayed frame (never dropped or coalesced; bounded by the journal).
    pub fn push_replay(&mut self, frame: EventFrame) {
        self.items.push_back(Item::Frame {
            frame,
            key: None,
            live: false,
        });
    }

    /// Queue a `gap` without dropping anything.
    pub fn push_gap(&mut self, from: u64, to: u64) {
        if let Some(Item::Gap(_, t)) = self.items.back_mut() {
            *t = (*t).max(to);
        } else {
            self.items.push_back(Item::Gap(from, to));
        }
    }

    /// Queue a live frame. `key` is `Some` for state topics.
    pub fn push_live(&mut self, frame: EventFrame, key: Option<String>) {
        if let Some(k) = &key {
            let pos = self.items.iter().position(
                |i| matches!(i, Item::Frame { key: Some(k2), live: true, .. } if k2 == k),
            );
            if let Some(pos) = pos {
                self.items.remove(pos);
                self.live -= 1;
            }
        }
        if self.live >= self.limit {
            self.overflow(frame.seq);
            return;
        }
        self.live += 1;
        self.items.push_back(Item::Frame {
            frame,
            key,
            live: true,
        });
    }

    fn overflow(&mut self, incoming_seq: u64) {
        let mut from = incoming_seq;
        let mut to = incoming_seq;
        self.items.retain(|i| match i {
            Item::Frame {
                frame, live: true, ..
            } => {
                from = from.min(frame.seq);
                to = to.max(frame.seq);
                false
            }
            _ => true,
        });
        self.live = 0;
        self.push_gap(from, to);
    }

    /// Number of queued live frames.
    #[must_use]
    pub fn live_len(&self) -> usize {
        self.live
    }

    /// Total queued items.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// True when nothing is queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Next serialized text frame.
    pub fn pop(&mut self) -> Option<String> {
        let item = self.items.pop_front()?;
        let json = match item {
            Item::Control(c) => serde_json::to_string(&c),
            Item::Gap(from, to) => serde_json::to_string(&ServerControl::Gap(GapMsg { from, to })),
            Item::Frame { frame, live, .. } => {
                if live {
                    self.live -= 1;
                }
                serde_json::to_string(&frame)
            }
        };
        json.ok()
    }
}

struct Shared {
    outbox: Mutex<Outbox>,
    notify: Notify,
    /// The token was revoked or expired: nothing more goes out.
    ended: AtomicBool,
}

impl Shared {
    fn with<R>(&self, f: impl FnOnce(&mut Outbox) -> R) -> R {
        let r = f(&mut self.outbox.lock());
        self.notify.notify_one();
        r
    }
}

/// Everything a session needs.
pub struct SessionCtx {
    /// Event source.
    pub source: Arc<dyn EventSource>,
    /// Command executor.
    pub commands: Arc<dyn WsCommandHandler>,
    /// Authenticated caller.
    pub principal: Principal,
    /// Checks the token of the caller again. `None` without a token (this computer).
    pub access: Option<Access>,
    /// Limits.
    pub cfg: SessionConfig,
}

/// Say goodbye to the peer, which may be gone already.
async fn close(
    sink: &mut futures::stream::SplitSink<WebSocket, Message>,
    code: u16,
    reason: &'static str,
) {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    let farewell = sink.send(Message::Close(Some(frame)));
    let _ = tokio::time::timeout(Duration::from_secs(1), farewell).await;
}

async fn writer(
    mut sink: futures::stream::SplitSink<WebSocket, Message>,
    shared: Arc<Shared>,
    send_timeout: Duration,
) {
    loop {
        if shared.ended.load(Ordering::Acquire) {
            return close(&mut sink, 1008, "access ended").await;
        }
        let next = shared.outbox.lock().pop();
        match next {
            Some(text) => {
                match tokio::time::timeout(send_timeout, sink.send(Message::text(text))).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => return,
                    Err(_) => return close(&mut sink, 1013, "send timeout").await,
                }
            }
            None => shared.notify.notified().await,
        }
    }
}

struct State {
    filter: TopicFilter,
    max_seen: u64,
    replayed_ahead: HashSet<u64>,
}

fn ingest(st: &mut State, ctx: &SessionCtx, shared: &Shared, frame: EventFrame) {
    if frame.seq <= st.max_seen {
        return;
    }
    let next = st.max_seen + 1;
    if frame.seq > next && !st.filter.is_empty() {
        shared.with(|o| o.push_gap(next, frame.seq - 1));
    }
    st.max_seen = frame.seq;
    if st.replayed_ahead.remove(&frame.seq) || !st.filter.matches(&frame.topic) {
        return;
    }
    let key = ctx.source.state_key(&frame);
    shared.with(|o| o.push_live(frame, key));
}

fn drain(
    rx: &mut broadcast::Receiver<EventFrame>,
    st: &mut State,
    ctx: &SessionCtx,
    shared: &Shared,
) -> bool {
    use broadcast::error::TryRecvError;
    loop {
        match rx.try_recv() {
            Ok(f) => ingest(st, ctx, shared, f),
            // The next retained frame identifies the missing range.
            Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Closed) => return false,
        }
    }
}

fn problem_msg(id: Option<String>, p: ApiProblem) -> ServerControl {
    ServerControl::Error(ErrorMsg { id, problem: p.0 })
}

fn handle_subscribe(
    st: &mut State,
    ctx: &SessionCtx,
    shared: &Shared,
    rx: &mut broadcast::Receiver<EventFrame>,
    m: ferrosky_proto::SubscribeMsg,
) {
    drain(rx, st, ctx, shared);
    st.filter.add(&m.topics);
    let replay = m
        .resume_after
        .map(|after| (after, ctx.source.replay(after, &st.filter)));
    let replayed_from = match &replay {
        Some((after, Ok(_))) => Some(*after),
        _ => None,
    };
    let ack = ServerControl::Subscribed(SubscribedMsg {
        id: m.id,
        topics: st.filter.patterns().to_vec(),
        replayed_from,
    });
    shared.with(|o| o.push_control(ack));
    match replay {
        Some((_, Ok(frames))) => {
            for f in frames {
                if f.seq > st.max_seen {
                    st.replayed_ahead.insert(f.seq);
                }
                shared.with(|o| o.push_replay(f));
            }
        }
        Some((_, Err(g))) => shared.with(|o| o.push_gap(g.from, g.to)),
        None => {}
    }
}

fn dispatch(
    st: &mut State,
    ctx: &SessionCtx,
    shared: &Arc<Shared>,
    rx: &mut broadcast::Receiver<EventFrame>,
    text: &str,
) {
    let msg: ClientMsg = match serde_json::from_str(text) {
        Ok(m) => m,
        Err(e) => {
            let id = serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .and_then(|v| v.get("id").and_then(|i| i.as_str().map(str::to_owned)));
            let p = ApiProblem::new(ProblemCode::BadRequest, format!("invalid message: {e}"))
                .with_reason("ws-message-invalid", &[]);
            shared.with(|o| o.push_control(problem_msg(id, p)));
            return;
        }
    };
    match msg {
        ClientMsg::Subscribe(m) => handle_subscribe(st, ctx, shared, rx, m),
        ClientMsg::Unsubscribe(m) => {
            st.filter.remove(&m.topics);
            let ack = ServerControl::Subscribed(SubscribedMsg {
                id: m.id,
                topics: st.filter.patterns().to_vec(),
                replayed_from: None,
            });
            shared.with(|o| o.push_control(ack));
        }
        ClientMsg::Ping(m) => {
            shared.with(|o| o.push_control(ServerControl::Pong(PongMsg { id: m.id })));
        }
        ClientMsg::MountJog(m) => {
            let cmd = ClientCommand::MountJog {
                direction: m.direction,
                rate_deg_s: m.rate_deg_s,
            };
            let required = command_scope(&cmd);
            if let Err(e) = crate::auth::require(required)(&ctx.principal) {
                shared.with(|o| o.push_control(problem_msg(m.id, e)));
                return;
            }
            let commands = ctx.commands.clone();
            let principal = ctx.principal.clone();
            let shared = shared.clone();
            tokio::spawn(async move {
                let reply = match commands.handle(&principal, cmd).await {
                    Ok(data) => ServerControl::Result(ResultMsg { id: m.id, data }),
                    Err(e) => problem_msg(m.id, e),
                };
                shared.with(|o| o.push_control(reply));
            });
        }
    }
}

/// Drive one session until the peer leaves or a write times out.
pub async fn run_session(socket: WebSocket, ctx: SessionCtx) {
    let (sink, mut stream) = socket.split();
    let mut rx = ctx.source.subscribe();
    let shared = Arc::new(Shared {
        outbox: Mutex::new(Outbox::new(ctx.cfg.queue_limit)),
        notify: Notify::new(),
        ended: AtomicBool::new(false),
    });
    let mut st = State {
        filter: TopicFilter::default(),
        max_seen: ctx.source.last_seq(),
        replayed_ahead: HashSet::new(),
    };
    shared.with(|o| {
        o.push_control(ServerControl::Hello(HelloMsg {
            server_version: ctx.source.server_version(),
            api_version: API_VERSION.to_owned(),
            last_seq: st.max_seen,
            session_id: ctx.source.session_id(),
            instance: ctx.source.instance(),
        }));
    });
    let mut writer = tokio::spawn(writer(sink, shared.clone(), ctx.cfg.send_timeout));
    let mut shutdown = ctx.source.shutdown();
    let mut check = tokio::time::interval(ctx.cfg.access_check);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            _ = check.tick() => if let Some(access) = &ctx.access && !access.still_granted().await {
                shared.ended.store(true, Ordering::Release);
                shared.notify.notify_one();
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut writer).await;
                break;
            },
            _ = &mut writer => break,
            incoming = stream.next() => match incoming {
                Some(Ok(Message::Text(t))) => dispatch(&mut st, &ctx, &shared, &mut rx, t.as_str()),
                Some(Ok(Message::Binary(_))) => {
                    let p = ApiProblem::new(ProblemCode::BadRequest, "binary frames are not supported").with_reason("ws-binary-unsupported", &[]);
                    shared.with(|o| o.push_control(problem_msg(None, p)));
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
            },
            ev = rx.recv() => match ev {
                Ok(f) => ingest(&mut st, &ctx, &shared, f),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
    writer.abort();
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::Timestamp;

    fn fr(seq: u64, topic: &str) -> EventFrame {
        EventFrame {
            seq,
            at: Timestamp::now(),
            topic: topic.into(),
            data: serde_json::json!({}),
        }
    }

    #[test]
    fn state_frames_coalesce_latest_wins() {
        let mut o = Outbox::new(4);
        for s in 1..=100 {
            o.push_live(fr(s, "device.state"), Some("camera".into()));
        }
        assert_eq!(o.live_len(), 1);
        let t = o.pop().unwrap();
        assert!(t.contains("\"seq\":100"));
        assert!(o.is_empty());
    }

    #[test]
    fn discrete_overflow_drops_backlog_and_gaps() {
        let mut o = Outbox::new(3);
        for s in 1..=5 {
            o.push_live(fr(s, "job.created"), None);
        }
        // frames 1..=3 queued, 4 overflows: backlog dropped, gap 1..=4, then 5 queued
        let first = o.pop().unwrap();
        assert!(
            first.contains("\"op\":\"gap\"")
                && first.contains("\"from\":1")
                && first.contains("\"to\":4")
        );
        assert!(o.pop().unwrap().contains("\"seq\":5"));
        assert!(o.pop().is_none());
    }
}
