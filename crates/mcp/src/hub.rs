// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Server-to-client notifications: `resources/updated`, `notifications/message` and
//! `tools/list_changed`.
//!
//! One pump task reads the daemon's events from the [`Backend`] and fans them out to the
//! subscribers (a legacy session or a `subscriptions/listen` request). It starts with the first
//! subscriber and stops with the last, so an idle daemon pays nothing.
//!
//! **A slow client cannot grow memory or stall the others.** Every subscriber has a bounded queue
//! and its own delivery task. A full queue drops the notification and counts it
//! ([`Hub::dropped`]). Updates are coalesced: each resource is announced at most once per
//! interval (default 1 s), however many events changed it.

#![expect(
    deprecated,
    reason = "MCP logging is deprecated for 2026-07-28 but still wanted for older clients"
)]

use crate::backend::Backend;
use crate::notify::{Severity, log_for};
use crate::resources::affected;
use futures::StreamExt as _;
use futures::future::BoxFuture;
use rmcp::RoleServer;
use rmcp::model::{
    LoggingLevel, LoggingMessageNotificationParam, ResourceUpdatedNotificationParam,
};
use rmcp::service::{Peer, SubscriptionSink};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Notifications queued per subscriber before new ones are dropped.
pub const QUEUE: usize = 64;
/// Log notifications the pump forwards per interval.
const LOGS_PER_INTERVAL: u32 = 20;

/// One notification for one subscriber.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// `notifications/resources/updated`.
    Updated(String),
    /// `notifications/tools/list_changed`.
    ToolsChanged,
    /// `notifications/message`.
    Log {
        /// Severity.
        severity: Severity,
        /// Topic of the event.
        topic: String,
        /// Message.
        message: String,
        /// The event payload.
        data: Value,
    },
}

/// How a subscriber receives notes.
pub trait Deliver: Send + Sync + 'static {
    /// Send one note. `false`: the subscriber is gone.
    fn deliver(&self, note: Note) -> BoxFuture<'_, bool>;

    /// The subscriber can take log notifications (a listen request cannot).
    fn takes_logs(&self) -> bool;
}

fn level_of(severity: Severity) -> LoggingLevel {
    match severity {
        Severity::Debug => LoggingLevel::Debug,
        Severity::Info => LoggingLevel::Info,
        Severity::Notice => LoggingLevel::Notice,
        Severity::Warning => LoggingLevel::Warning,
        Severity::Error => LoggingLevel::Error,
        Severity::Critical => LoggingLevel::Critical,
        Severity::Alert => LoggingLevel::Alert,
        Severity::Emergency => LoggingLevel::Emergency,
    }
}

/// The severity of an MCP logging level.
#[must_use]
pub fn severity_of(level: LoggingLevel) -> Severity {
    match level {
        LoggingLevel::Debug => Severity::Debug,
        LoggingLevel::Info => Severity::Info,
        LoggingLevel::Notice => Severity::Notice,
        LoggingLevel::Warning => Severity::Warning,
        LoggingLevel::Error => Severity::Error,
        LoggingLevel::Critical => Severity::Critical,
        LoggingLevel::Alert => Severity::Alert,
        LoggingLevel::Emergency => Severity::Emergency,
    }
}

/// A legacy session (protocol versions before 2026-07-28): a peer that stays connected.
pub(crate) struct PeerDeliver(pub Peer<RoleServer>);

impl Deliver for PeerDeliver {
    fn deliver(&self, note: Note) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            let sent = match note {
                Note::Updated(uri) => {
                    self.0
                        .notify_resource_updated(ResourceUpdatedNotificationParam::new(uri))
                        .await
                }
                Note::ToolsChanged => self.0.notify_tool_list_changed().await,
                Note::Log {
                    severity,
                    topic,
                    message,
                    data,
                } => {
                    let param = LoggingMessageNotificationParam::new(
                        level_of(severity),
                        json!({"message": message, "event": data}),
                    )
                    .with_logger(topic);
                    self.0.notify_logging_message(param).await
                }
            };
            sent.is_ok() && !self.0.is_transport_closed()
        })
    }

    fn takes_logs(&self) -> bool {
        true
    }
}

/// A `subscriptions/listen` request (protocol version 2026-07-28).
pub(crate) struct ListenDeliver(pub SubscriptionSink);

impl Deliver for ListenDeliver {
    fn deliver(&self, note: Note) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            let sent = match note {
                Note::Updated(uri) => self.0.notify_resource_updated(uri).await,
                Note::ToolsChanged => self.0.notify_tool_list_changed().await,
                Note::Log { .. } => return true,
            };
            sent.is_ok()
        })
    }

    fn takes_logs(&self) -> bool {
        false
    }
}

/// One subscriber: its filters, its bounded queue and its counters.
pub struct Sub {
    tx: mpsc::Sender<Note>,
    uris: Mutex<HashSet<String>>,
    /// Lowest severity to send, as an index; `NO_LOGS` for none.
    level: AtomicU8,
    tools: AtomicBool,
    logs: bool,
    closed: Arc<AtomicBool>,
    dropped: AtomicU64,
}

const NO_LOGS: u8 = u8::MAX;

fn severity_index(severity: Severity) -> u8 {
    severity as u8
}

impl Sub {
    /// Start the delivery task of a subscriber. It ends when the queue is dropped or a delivery
    /// fails.
    #[must_use]
    pub fn spawn(deliver: impl Deliver) -> Arc<Self> {
        Self::spawn_with_queue(deliver, QUEUE)
    }

    pub(crate) fn spawn_with_queue(deliver: impl Deliver, queue: usize) -> Arc<Self> {
        let (tx, mut rx) = mpsc::channel(queue);
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        let logs = deliver.takes_logs();
        tokio::spawn(async move {
            while let Some(note) = rx.recv().await {
                if !deliver.deliver(note).await {
                    break;
                }
            }
            flag.store(true, Ordering::Relaxed);
        });
        Arc::new(Self {
            tx,
            uris: Mutex::new(HashSet::new()),
            level: AtomicU8::new(NO_LOGS),
            tools: AtomicBool::new(true),
            logs,
            closed,
            dropped: AtomicU64::new(0),
        })
    }

    /// Announce updates of `uri` to this subscriber.
    pub fn subscribe(&self, uri: &str) {
        self.uris
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(uri.to_owned());
    }

    /// Stop announcing `uri`.
    pub fn unsubscribe(&self, uri: &str) {
        self.uris
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(uri);
    }

    /// Send log notifications of at least `severity` (`logging/setLevel`).
    pub fn set_level(&self, severity: Severity) {
        self.level
            .store(severity_index(severity), Ordering::Relaxed);
    }

    /// Whether this subscriber wants `tools/list_changed` (a listen request may decline it).
    pub fn set_tools(&self, wanted: bool) {
        self.tools.store(wanted, Ordering::Relaxed);
    }

    fn wants(&self, uri: &str) -> bool {
        self.uris
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(uri)
    }

    fn wants_log(&self, severity: Severity) -> bool {
        self.logs && self.level.load(Ordering::Relaxed) <= severity_index(severity)
    }

    fn offer(&self, note: Note) {
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        if self.tx.try_send(note).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Notifications dropped because the queue was full.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Notes waiting in the queue.
    #[must_use]
    pub fn queued(&self) -> usize {
        self.tx.max_capacity() - self.tx.capacity()
    }

    /// The delivery task ended (the client is gone).
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Queue a note directly (used by the hub and by tests).
    pub fn push(&self, note: Note) {
        self.offer(note);
    }
}

/// The set of subscribers and the pump that feeds them.
pub struct Hub {
    backend: Arc<dyn Backend>,
    subs: Mutex<Vec<Arc<Sub>>>,
    running: AtomicBool,
    cancel: CancellationToken,
    interval: Duration,
    dropped_total: AtomicU64,
}

impl Hub {
    /// A hub that reads events from `backend` and coalesces updates over `interval`.
    #[must_use]
    pub fn new(
        backend: Arc<dyn Backend>,
        interval: Duration,
        cancel: CancellationToken,
    ) -> Arc<Self> {
        Arc::new(Self {
            backend,
            subs: Mutex::new(Vec::new()),
            running: AtomicBool::new(false),
            cancel,
            interval,
            dropped_total: AtomicU64::new(0),
        })
    }

    /// Add a subscriber and start the pump when it is not running.
    pub fn add(self: &Arc<Self>, sub: Arc<Sub>) {
        self.subs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(sub);
        if !self.running.swap(true, Ordering::AcqRel) {
            let hub = self.clone();
            tokio::spawn(async move { hub.pump().await });
        }
    }

    /// Remove a subscriber.
    pub fn remove(&self, sub: &Arc<Sub>) {
        self.fold_dropped(sub);
        self.subs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|s| !Arc::ptr_eq(s, sub));
    }

    fn fold_dropped(&self, sub: &Sub) {
        self.dropped_total
            .fetch_add(sub.dropped.swap(0, Ordering::Relaxed), Ordering::Relaxed);
    }

    /// Notifications dropped for slow clients since the start, over all subscribers.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        let live: u64 = self
            .subs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|s| s.dropped())
            .sum();
        live + self.dropped_total.load(Ordering::Relaxed)
    }

    /// Subscribers now.
    #[must_use]
    pub fn subscribers(&self) -> usize {
        self.subs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    fn snapshot(&self) -> Vec<Arc<Sub>> {
        self.subs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Tell every subscriber that wants it that the tool list changed.
    pub fn tools_changed(&self) {
        for sub in self.snapshot() {
            if sub.tools.load(Ordering::Relaxed) {
                sub.offer(Note::ToolsChanged);
            }
        }
    }

    /// Drop the subscribers whose client is gone. `true` when none are left.
    fn prune(&self) -> bool {
        let mut subs = self.subs.lock().unwrap_or_else(PoisonError::into_inner);
        subs.retain(|sub| {
            let keep = !sub.is_closed();
            if !keep {
                self.dropped_total
                    .fetch_add(sub.dropped.swap(0, Ordering::Relaxed), Ordering::Relaxed);
            }
            keep
        });
        subs.is_empty()
    }

    fn flush(&self, dirty: &mut HashSet<String>) {
        if dirty.is_empty() {
            return;
        }
        let subs = self.snapshot();
        for uri in dirty.drain() {
            for sub in subs.iter().filter(|s| s.wants(&uri)) {
                sub.offer(Note::Updated(uri.clone()));
            }
        }
    }

    fn wanted(&self, uri: &str) -> bool {
        self.snapshot().iter().any(|s| s.wants(uri))
    }

    fn log(&self, topic: &str, data: &Value, severity: Severity, message: &str) {
        for sub in self.snapshot().iter().filter(|s| s.wants_log(severity)) {
            sub.offer(Note::Log {
                severity,
                topic: topic.to_owned(),
                message: message.to_owned(),
                data: data.clone(),
            });
        }
    }

    async fn pump(self: Arc<Self>) {
        loop {
            self.pump_once().await;
            if self.cancel.is_cancelled() {
                return;
            }
            // Leave the running state, then look again: a subscriber may have arrived since.
            self.running.store(false, Ordering::Release);
            if self.subscribers() == 0 || self.running.swap(true, Ordering::AcqRel) {
                return;
            }
            // Events ended while subscribers wait (the backend closed the stream): back off.
            tokio::time::sleep(self.interval).await;
        }
    }

    async fn pump_once(&self) {
        let mut events = self.backend.events(vec!["*".to_owned()], None);
        let mut tick = tokio::time::interval(self.interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut dirty = HashSet::new();
        let mut logs_left = LOGS_PER_INTERVAL;
        loop {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                _ = tick.tick() => {
                    self.flush(&mut dirty);
                    logs_left = LOGS_PER_INTERVAL;
                    if self.prune() {
                        return;
                    }
                }
                event = events.next() => {
                    let Some(event) = event else { return };
                    for uri in affected(&event.topic, &event.data) {
                        if self.wanted(&uri) {
                            dirty.insert(uri);
                        }
                    }
                    if logs_left > 0
                        && let Some((severity, message)) = log_for(&event.topic, &event.data)
                    {
                        logs_left -= 1;
                        self.log(&event.topic, &event.data, severity, &message);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{McpEvent, OperationCall, OperationOutcome};
    use futures::stream::BoxStream;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;

    /// A client that never reads: its delivery blocks.
    struct Stalled(Arc<AtomicUsize>);

    impl Deliver for Stalled {
        fn deliver(&self, _note: Note) -> BoxFuture<'_, bool> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Box::pin(futures::future::pending())
        }

        fn takes_logs(&self) -> bool {
            true
        }
    }

    struct Events(tokio::sync::broadcast::Sender<McpEvent>);

    impl Backend for Events {
        fn openapi(&self) -> Value {
            json!({})
        }

        fn call(&self, _call: OperationCall) -> BoxFuture<'_, OperationOutcome> {
            Box::pin(async {
                OperationOutcome {
                    status: 404,
                    content_type: None,
                    headers: Vec::new(),
                    body: Vec::new(),
                }
            })
        }

        fn events(
            &self,
            _topics: Vec<String>,
            _after: Option<u64>,
        ) -> BoxStream<'static, McpEvent> {
            let rx = self.0.subscribe();
            tokio_stream_like(rx)
        }
    }

    fn tokio_stream_like(
        rx: tokio::sync::broadcast::Receiver<McpEvent>,
    ) -> BoxStream<'static, McpEvent> {
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            loop {
                match rx.recv().await {
                    Ok(event) => return Some((event, rx)),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        }))
    }

    #[tokio::test]
    async fn a_client_that_never_reads_stays_bounded() {
        let delivered = Arc::new(AtomicUsize::new(0));
        let sub = Sub::spawn_with_queue(Stalled(delivered.clone()), 8);
        for i in 0..10_000 {
            sub.push(Note::Updated(format!("ferrosky://jobs/{i}")));
        }
        assert!(sub.queued() <= 8, "the queue is bounded: {}", sub.queued());
        assert!(
            sub.dropped() >= 10_000 - 9 - 8,
            "the rest is dropped and counted: {}",
            sub.dropped()
        );
        // The first note is stuck in delivery; nothing else was delivered.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(delivered.load(Ordering::Relaxed), 1);
    }

    struct Fast(mpsc::UnboundedSender<Note>);
    impl Deliver for Fast {
        fn deliver(&self, note: Note) -> BoxFuture<'_, bool> {
            let _ = self.0.send(note);
            Box::pin(async { true })
        }
        fn takes_logs(&self) -> bool {
            false
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_hub_coalesces_a_burst_and_a_slow_client_does_not_stall_a_fast_one() {
        let (tx, _keep) = tokio::sync::broadcast::channel(4096);
        let hub = Hub::new(
            Arc::new(Events(tx.clone())),
            Duration::from_secs(1),
            CancellationToken::new(),
        );
        let stalled = Sub::spawn_with_queue(Stalled(Arc::new(AtomicUsize::new(0))), 4);
        stalled.subscribe("ferrosky://images/latest");
        let (seen_tx, mut seen_rx) = mpsc::unbounded_channel();
        let fast = Sub::spawn(Fast(seen_tx));
        fast.subscribe("ferrosky://images/latest");
        hub.add(stalled.clone());
        hub.add(fast.clone());
        tokio::task::yield_now().await;
        // 500 image events inside one interval.
        for seq in 0..500 {
            let _ = tx.send(McpEvent {
                seq,
                topic: "image.saved".to_owned(),
                data: json!({"id": format!("{seq}")}),
            });
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let mut got = Vec::new();
        while let Ok(note) = seen_rx.try_recv() {
            got.push(note);
        }
        assert_eq!(
            got,
            [Note::Updated("ferrosky://images/latest".to_owned())],
            "one update for the whole burst"
        );
        assert!(stalled.queued() <= 4);
    }
}
