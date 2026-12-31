// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Delivery: one bounded queue feeds one task. The task sends to every channel that listens to
//! the rule, retries failed attempts after 2, 8 and 30 s without blocking the others, and records
//! every outcome in the ledger. Nothing here waits for the event bus.

use super::keep::ReportDesk;
use super::rules::Candidate;
use super::store::{ChannelRecord, ChannelStore};
use super::{NotificationOptions, PreviewFn};
use crate::events::Event;
use ferrosky_core::bus::EventBus;
use ferrosky_core::clock::Clock;
use ferrosky_notify::{Channel, ChannelKind, Message, NotifyError, build_with_timeout};
use ferrosky_proto::{
    DeliveryOutcome, NotificationCounters, NotificationDelivery, NotificationDeliveryPage,
    Timestamp,
};
use futures::StreamExt as _;
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc;
use tokio::time::Instant;
use uuid::Uuid;

/// Attempts running at the same time.
const MAX_IN_FLIGHT: usize = 8;

/// A delivery event on the bus (topics `notification.*` and `report.created`).
#[derive(Clone, Debug)]
pub enum NotificationEvent {
    /// A message reached its channel (`notification.delivered`).
    Delivered(NotificationDelivery),
    /// A message failed after the last retry (`notification.failed`).
    Failed(NotificationDelivery),
    /// A session report was stored (`report.created`).
    ReportCreated(ferrosky_proto::ReportSummary),
}

/// History of deliveries and the queue counters.
pub(super) struct Ledger {
    entries: Mutex<VecDeque<NotificationDelivery>>,
    next: AtomicU64,
    capacity: usize,
    pub(super) queued: AtomicU64,
    pub(super) delivered: AtomicU64,
    pub(super) failed: AtomicU64,
    pub(super) coalesced: AtomicU64,
    pub(super) dropped: AtomicU64,
    bus: EventBus<Event>,
    clock: Arc<dyn Clock>,
}

impl Ledger {
    pub(super) fn new(capacity: usize, bus: EventBus<Event>, clock: Arc<dyn Clock>) -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            next: AtomicU64::new(1),
            capacity,
            queued: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            coalesced: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            bus,
            clock,
        }
    }

    pub(super) fn counters(&self) -> NotificationCounters {
        NotificationCounters {
            queued: self.queued.load(Ordering::Relaxed),
            delivered: self.delivered.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            coalesced: self.coalesced.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
        }
    }

    /// Record the end of a delivery and publish it.
    #[allow(clippy::too_many_arguments)] // A flat record of one delivery.
    pub(super) fn record(
        &self,
        channel_id: Uuid,
        channel_name: &str,
        rule: &str,
        title: &str,
        attempts: u32,
        result: &Result<(), NotifyError>,
    ) -> NotificationDelivery {
        let delivery = NotificationDelivery {
            id: self.next.fetch_add(1, Ordering::Relaxed).to_string(),
            at: Timestamp(self.clock.now()),
            channel_id,
            channel_name: channel_name.to_owned(),
            rule: rule.to_owned(),
            title: title.to_owned(),
            outcome: if result.is_ok() {
                DeliveryOutcome::Delivered
            } else {
                DeliveryOutcome::Failed
            },
            attempts,
            error: result.as_ref().err().map(ToString::to_string),
            error_class: result.as_ref().err().map(|e| e.class().to_owned()),
        };
        {
            let mut entries = self.entries.lock();
            entries.push_front(delivery.clone());
            entries.truncate(self.capacity);
        }
        let event = if result.is_ok() {
            self.delivered.fetch_add(1, Ordering::Relaxed);
            NotificationEvent::Delivered(delivery.clone())
        } else {
            self.failed.fetch_add(1, Ordering::Relaxed);
            NotificationEvent::Failed(delivery.clone())
        };
        self.bus.emit(Event::Notification(Arc::new(event)));
        delivery
    }

    /// A page, newest first. The cursor is the id of the last entry of the previous page.
    pub(super) fn page(
        &self,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<NotificationDeliveryPage, super::NotificationError> {
        let before = match cursor {
            None => u64::MAX,
            Some(raw) => raw
                .parse::<u64>()
                .map_err(|_| super::NotificationError::CursorInvalid)?,
        };
        let entries = self.entries.lock();
        let mut matching = entries
            .iter()
            .filter(|e| e.id.parse::<u64>().is_ok_and(|id| id < before));
        let items: Vec<_> = matching.by_ref().take(limit).cloned().collect();
        let next_cursor = matching
            .next()
            .and_then(|_| items.last())
            .map(|e| e.id.clone());
        drop(entries);
        Ok(NotificationDeliveryPage {
            items,
            next_cursor,
            counters: self.counters(),
        })
    }
}

/// Send one message to one channel right now, once, and record it (channel test, report send).
pub(super) async fn send_direct(
    ledger: &Ledger,
    record: &ChannelRecord,
    http: &reqwest::Client,
    options: &NotificationOptions,
    message: &Message,
    rule: &str,
) -> Result<(), NotifyError> {
    let result = match build_with_timeout(&record.settings, http, options.request_timeout) {
        Ok(channel) => channel.send(message).await,
        Err(error) => Err(error),
    };
    ledger.record(record.id, &record.name, rule, &message.title, 1, &result);
    result
}

/// The channel can carry a file.
pub(super) fn carries_files(record: &ChannelRecord) -> bool {
    matches!(
        record.settings.kind(),
        ChannelKind::Email | ChannelKind::Discord
    )
}

struct Attempt {
    channel_id: Uuid,
    channel_name: String,
    channel: Arc<dyn Channel>,
    message: Arc<Message>,
    rule: &'static str,
    attempts: u32,
}

/// The delivery task.
pub(super) struct Worker {
    pub(super) rx: mpsc::Receiver<Candidate>,
    pub(super) store: Arc<ChannelStore>,
    pub(super) ledger: Arc<Ledger>,
    pub(super) http: reqwest::Client,
    pub(super) options: NotificationOptions,
    pub(super) preview: PreviewFn,
    pub(super) desk: Arc<ReportDesk>,
    pub(super) shutdown: ferrosky_core::CancellationToken,
}

impl Worker {
    pub(super) async fn run(mut self) {
        let mut ready: VecDeque<Attempt> = VecDeque::new();
        let mut retries: Vec<(Instant, Attempt)> = Vec::new();
        let mut in_flight: FuturesUnordered<
            BoxFuture<'static, (Attempt, Result<(), NotifyError>)>,
        > = FuturesUnordered::new();
        loop {
            while in_flight.len() < MAX_IN_FLIGHT
                && let Some(attempt) = ready.pop_front()
            {
                in_flight.push(Box::pin(async move {
                    let result = attempt.channel.send(&attempt.message).await;
                    (attempt, result)
                }));
            }
            let next_retry = retries.iter().map(|(due, _)| *due).min();
            // Take a new message only while there is room: the queue of 64 then fills up and
            // the observer drops the excess instead of this task growing without bound.
            let room = ready.len() + in_flight.len() < MAX_IN_FLIGHT;
            tokio::select! {
                biased;
                () = self.shutdown.cancelled() => break,
                Some((mut attempt, result)) = in_flight.next(), if !in_flight.is_empty() => {
                    attempt.attempts += 1;
                    let delay = self.options.retry_delays.get(attempt.attempts as usize - 1);
                    match (&result, delay) {
                        (Err(error), Some(delay)) if error.is_retryable() => {
                            retries.push((Instant::now() + *delay, attempt));
                        }
                        _ => {
                            self.ledger.record(
                                attempt.channel_id,
                                &attempt.channel_name,
                                attempt.rule,
                                &attempt.message.title,
                                attempt.attempts,
                                &result,
                            );
                        }
                    }
                }
                () = async {
                    match next_retry {
                        Some(due) => tokio::time::sleep_until(due).await,
                        None => std::future::pending().await,
                    }
                } => {
                    let now = Instant::now();
                    let (due, later): (Vec<_>, Vec<_>) =
                        retries.drain(..).partition(|(at, _)| *at <= now);
                    retries = later;
                    ready.extend(due.into_iter().map(|(_, attempt)| attempt));
                }
                candidate = self.rx.recv(), if room => {
                    let Some(candidate) = candidate else { break };
                    ready.extend(self.expand(candidate).await);
                }
            }
        }
    }

    /// One attempt per enabled channel that listens to the rule.
    async fn expand(&self, candidate: Candidate) -> Vec<Attempt> {
        let channels = self.store.snapshot();
        let listening: Vec<&ChannelRecord> = channels
            .iter()
            .filter(|c| c.enabled && c.rules.contains(&candidate.rule))
            .collect();
        if listening.is_empty() {
            return Vec::new();
        }
        let image = match candidate.image {
            Some(id) => tokio::time::timeout(self.options.request_timeout, (self.preview)(id))
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let mut message = Message::new(
            candidate.title,
            candidate.body,
            candidate.severity,
            candidate.rule.as_str(),
            candidate.at,
        );
        message.image = image;
        if let Some(report) = candidate.report
            && listening.iter().any(|c| carries_files(c))
        {
            message.attachment = self.desk.attachment(report).await;
        }
        let message = Arc::new(message);
        let mut out = Vec::new();
        for record in listening {
            match build_with_timeout(&record.settings, &self.http, self.options.request_timeout) {
                Ok(channel) => out.push(Attempt {
                    channel_id: record.id,
                    channel_name: record.name.clone(),
                    channel,
                    message: message.clone(),
                    rule: candidate.rule.as_str(),
                    attempts: 0,
                }),
                Err(error) => {
                    self.ledger.record(
                        record.id,
                        &record.name,
                        candidate.rule.as_str(),
                        &message.title,
                        0,
                        &Err(error),
                    );
                }
            }
        }
        out
    }
}
