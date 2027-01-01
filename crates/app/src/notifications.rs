// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Notifications and session reports (M14, API.md section 17).
//!
//! Three tasks listen to the event bus and never block it:
//!
//! - the observer maps events to messages, drops repeats inside the coalescing window and offers
//!   the rest to a bounded queue of 64 (a full queue counts as dropped);
//! - the delivery task (see [`delivery`]) sends them, with retries after 2, 8 and 30 s;
//! - the session task builds the session report from the same events and stores it when the
//!   session closes.
//!
//! Channels live in `<data>/notifications.toml` (owner-only, secrets write-only on the wire);
//! reports in `<data>/reports/`. The open session is written to `<data>/session-open.json` while
//! it grows, so a crash or a restart does not cost the night its report.

mod delivery;
mod keep;
mod night;
mod page;
mod recorder;
mod render;
mod reports;
mod rules;
mod store;
#[cfg(test)]
mod tests;

pub use delivery::NotificationEvent;
pub use night::{AltitudeFn, RigFn, StepFn};

/// The folder pictures go to now. Called where blocking is allowed.
pub type FolderFn = Arc<dyn Fn() -> PathBuf + Send + Sync>;
pub use render::markdown as report_markdown;
pub use store::{ChannelRecord, MAX_CHANNELS};

use crate::events::Event;
use bytes::Bytes;
use delivery::{Ledger, Worker, carries_files, send_direct};
use ferrosky_core::CancellationToken;
use ferrosky_core::bus::{EventBus, Stamped, Subscription};
use ferrosky_core::clock::Clock;
use ferrosky_notify::{ChannelKind, Message, NotifyError, Severity, Violation};
use ferrosky_proto::{
    NotificationChannelInput, NotificationCounters, NotificationDeliveryPage,
    NotificationJobFailure, NotificationJobResult, NotificationRule, NotificationRuleInfo,
    ReportCloseReason, ReportLanguage, ReportPage, ReportSettings, SessionReport,
};
use futures::future::BoxFuture;
use keep::{ReportDesk, SettingsStore};
use recorder::{Applied, Recorder};
use reports::ReportStore;
use rules::{Candidate, Mapper};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use store::ChannelStore;
use tokio::sync::{broadcast, mpsc, oneshot};
use uuid::Uuid;

/// Renders the JPEG for an image id (`None` when the image is gone or cannot be rendered).
pub type PreviewFn = Arc<dyn Fn(Uuid) -> BoxFuture<'static, Option<Bytes>> + Send + Sync>;
/// Waits until every frame in the save queue is written.
pub type FlushFn = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;
/// The safety monitor's verdict: `Some(false)` is unsafe, `None` is unknown or not connected.
pub type SafetyFn = Arc<dyn Fn() -> Option<bool> + Send + Sync>;
/// Altitude of the Sun in degrees at an instant (`None` without a usable site).
pub type SunFn = Arc<dyn Fn(jiff::Timestamp) -> Option<f64> + Send + Sync>;

/// Tunables. The defaults are the product values; tests shorten them.
#[derive(Clone, Debug)]
pub struct NotificationOptions {
    /// Repeats of a rule with the same key inside this window are merged (60 s).
    pub coalesce_window: Duration,
    /// Waits before the second, third and fourth attempt (2, 8, 30 s).
    pub retry_delays: Vec<Duration>,
    /// Messages waiting for the delivery task (64).
    pub queue_capacity: usize,
    /// Timeout of one request (10 s).
    pub request_timeout: Duration,
    /// How often an open session is checked for astronomical dawn (60 s).
    pub dawn_check: Duration,
    /// Deliveries kept for `GET /notifications/deliveries` (200).
    pub history: usize,
    /// Reports kept on disk (365).
    pub keep_reports: usize,
    /// How often the open session is written to disk (60 s).
    pub checkpoint: Duration,
    /// The same after a saved frame (10 s).
    pub checkpoint_frame: Duration,
    /// An open session older than this is closed at the next start instead of continued (12 h).
    pub resume_within: Duration,
}

impl Default for NotificationOptions {
    fn default() -> Self {
        Self {
            coalesce_window: Duration::from_secs(60),
            retry_delays: vec![
                Duration::from_secs(2),
                Duration::from_secs(8),
                Duration::from_secs(30),
            ],
            queue_capacity: 64,
            request_timeout: Duration::from_secs(10),
            dawn_check: Duration::from_secs(60),
            history: 200,
            keep_reports: 365,
            checkpoint: Duration::from_secs(60),
            checkpoint_frame: Duration::from_secs(10),
            resume_within: Duration::from_hours(12),
        }
    }
}

/// What [`NotificationService::start`] needs.
pub struct NotificationDeps {
    /// The data directory (`notifications.toml` and `reports/` live in it).
    pub data: PathBuf,
    /// The application bus.
    pub bus: EventBus<Event>,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Shared HTTP client.
    pub http: reqwest::Client,
    /// Stops the tasks.
    pub shutdown: CancellationToken,
    /// Safety monitor probe.
    pub safety: SafetyFn,
    /// JPEG renderer for the last image of a report.
    pub preview: PreviewFn,
    /// Save queue drain.
    pub flush: FlushFn,
    /// Sun altitude probe for the dawn rule.
    pub sun_altitude: SunFn,
    /// Names of the steps of the running sequence.
    pub step: StepFn,
    /// Profile and connected devices for the report.
    pub rig: RigFn,
    /// Altitudes of a target and of the Moon.
    pub altitude: AltitudeFn,
    /// The picture folder; pages are saved below it.
    pub images: FolderFn,
    /// Tunables.
    pub options: NotificationOptions,
}

/// Why a notification call failed.
#[derive(Debug, thiserror::Error)]
pub enum NotificationError {
    /// No such channel.
    #[error("channel {0} not found")]
    NotFound(Uuid),
    /// No such report.
    #[error("report {0} not found")]
    ReportNotFound(Uuid),
    /// The request has invalid fields.
    #[error("invalid channel ({} problem(s))", .0.len())]
    Invalid(Vec<Violation>),
    /// The channel limit is reached.
    #[error("at most {MAX_CHANNELS} channels are supported")]
    Limit,
    /// `If-Match` did not match.
    #[error("the channel changed since the given entity tag")]
    PreconditionFailed {
        /// Entity tag of the stored channel.
        current_etag: String,
    },
    /// Reading or writing a file failed.
    #[error("notification store failure: {0}")]
    Store(String),
    /// There is no open session with content to close.
    #[error("no session with frames or a sequence run is open")]
    NoSession,
    /// The page cursor is not valid.
    #[error("invalid cursor")]
    CursorInvalid,
    /// The service refused or lost the message.
    #[error("delivery to {channel} failed: {source}")]
    Delivery {
        /// Channel name.
        channel: String,
        /// Typed cause.
        source: NotifyError,
    },
    /// The service is shutting down.
    #[error("the notification service is stopping")]
    Stopping,
}

/// Most targets with a picture in a report.
const PICTURES_MAX: usize = 24;

struct Inner {
    store: Arc<ChannelStore>,
    desk: Arc<ReportDesk>,
    ledger: Arc<Ledger>,
    http: reqwest::Client,
    options: NotificationOptions,
    preview: PreviewFn,
    session: mpsc::Sender<SessionCommand>,
}

/// Channels, rules, deliveries and session reports. Cheap to clone.
#[derive(Clone)]
pub struct NotificationService(Arc<Inner>);

enum SessionCommand {
    Close(oneshot::Sender<Result<Arc<SessionReport>, NotificationError>>),
}

impl NotificationService {
    /// Open the stores and start the three tasks.
    ///
    /// # Errors
    /// [`NotificationError::Store`] when `notifications.toml` cannot be read or parsed.
    pub async fn start(deps: NotificationDeps) -> Result<Self, NotificationError> {
        let NotificationDeps {
            data,
            bus,
            clock,
            http,
            shutdown,
            safety,
            preview,
            flush,
            sun_altitude,
            step,
            rig,
            altitude,
            images,
            options,
        } = deps;
        let store = Arc::new(ChannelStore::open(data.clone()).await?);
        let reports =
            Arc::new(ReportStore::open(data.join("reports"), options.keep_reports).await?);
        let desk = Arc::new(ReportDesk {
            reports,
            settings: SettingsStore::open(&data).await?,
        });
        let ledger = Arc::new(Ledger::new(options.history, bus.clone(), clock.clone()));
        let (queue_tx, queue_rx) = mpsc::channel(options.queue_capacity.max(1));
        let (session_tx, session_rx) = mpsc::channel(4);

        // Subscribe before the tasks start so that no event after `start` is missed.
        let observer_rx = bus.subscribe();
        let session_events = bus.subscribe();

        tokio::spawn(
            Worker {
                rx: queue_rx,
                store: store.clone(),
                ledger: ledger.clone(),
                http: http.clone(),
                options: options.clone(),
                preview: preview.clone(),
                desk: desk.clone(),
                shutdown: shutdown.clone(),
            }
            .run(),
        );
        tokio::spawn(
            Observer {
                rx: observer_rx,
                mapper: Mapper::new(safety.clone()),
                store: store.clone(),
                desk: desk.clone(),
                ledger: ledger.clone(),
                queue: queue_tx,
                window: options.coalesce_window,
                seen: HashMap::new(),
                shutdown: shutdown.clone(),
            }
            .run(),
        );
        tokio::spawn(
            SessionTask {
                rx: session_events,
                commands: session_rx,
                recorder: Recorder::new(safety, step),
                desk: desk.clone(),
                preview: preview.clone(),
                picture_timeout: options.request_timeout,
                rig,
                altitude,
                images,
                open_file: keep::open_session_path(&data),
                checkpoint: options.checkpoint,
                checkpoint_frame: options.checkpoint_frame,
                resume_within: options.resume_within,
                next_checkpoint: None,
                last_checkpoint: None,
                kept: Vec::new(),
                bus,
                clock,
                flush,
                sun_altitude,
                dawn_check: options.dawn_check,
                was_dark: None,
                shutdown,
            }
            .run(),
        );
        Ok(Self(Arc::new(Inner {
            store,
            desk,
            ledger,
            http,
            options,
            preview,
            session: session_tx,
        })))
    }

    /// Channel kinds this build can send to.
    #[must_use]
    pub fn channel_kinds() -> Vec<String> {
        ChannelKind::ALL
            .iter()
            .map(|kind| kind.as_str().to_owned())
            .collect()
    }

    /// The rules, with their defaults.
    #[must_use]
    pub fn rules(&self) -> Vec<NotificationRuleInfo> {
        let seconds = u32::try_from(self.0.options.coalesce_window.as_secs()).unwrap_or(u32::MAX);
        rules::catalogue(seconds)
    }

    /// All channels in creation order.
    #[must_use]
    pub fn channels(&self) -> Vec<ChannelRecord> {
        self.0.store.snapshot().as_ref().clone()
    }

    /// One channel.
    ///
    /// # Errors
    /// [`NotificationError::NotFound`].
    pub fn channel(&self, id: Uuid) -> Result<ChannelRecord, NotificationError> {
        self.0.store.get(id).ok_or(NotificationError::NotFound(id))
    }

    /// Add a channel.
    ///
    /// # Errors
    /// [`NotificationError::Invalid`], [`NotificationError::Limit`] or a store failure.
    pub async fn create_channel(
        &self,
        input: &NotificationChannelInput,
    ) -> Result<ChannelRecord, NotificationError> {
        self.0.store.create(input).await
    }

    /// Replace a channel. Secrets left out of the request keep their stored value.
    ///
    /// # Errors
    /// [`NotificationError::NotFound`], [`NotificationError::PreconditionFailed`] or
    /// [`NotificationError::Invalid`].
    pub async fn replace_channel(
        &self,
        id: Uuid,
        if_match: Option<&str>,
        input: &NotificationChannelInput,
    ) -> Result<ChannelRecord, NotificationError> {
        self.0.store.replace(id, if_match, input).await
    }

    /// Remove a channel.
    ///
    /// # Errors
    /// [`NotificationError::NotFound`] or [`NotificationError::PreconditionFailed`].
    pub async fn delete_channel(
        &self,
        id: Uuid,
        if_match: Option<&str>,
    ) -> Result<(), NotificationError> {
        self.0.store.delete(id, if_match).await
    }

    /// Deliveries, newest first.
    ///
    /// # Errors
    /// [`NotificationError::CursorInvalid`].
    pub fn deliveries(
        &self,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<NotificationDeliveryPage, NotificationError> {
        self.0.ledger.page(limit, cursor)
    }

    /// Queue counters since the daemon started.
    #[must_use]
    pub fn counters(&self) -> NotificationCounters {
        self.0.ledger.counters()
    }

    /// Stored reports, newest first.
    ///
    /// # Errors
    /// [`NotificationError::CursorInvalid`].
    pub fn reports(
        &self,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<ReportPage, NotificationError> {
        self.0.desk.reports.page(limit, cursor)
    }

    /// One report without its details.
    ///
    /// # Errors
    /// [`NotificationError::ReportNotFound`].
    pub fn report(&self, id: Uuid) -> Result<Arc<SessionReport>, NotificationError> {
        self.0
            .desk
            .reports
            .get(id)
            .ok_or(NotificationError::ReportNotFound(id))
    }

    /// One report with its details, if it has any.
    ///
    /// # Errors
    /// [`NotificationError::ReportNotFound`] or a store failure.
    pub async fn report_details(&self, id: Uuid) -> Result<Arc<SessionReport>, NotificationError> {
        self.0.desk.reports.full(id).await
    }

    /// The report as a page that needs nothing else, in the language of the settings by default.
    ///
    /// # Errors
    /// [`NotificationError::ReportNotFound`] or a store failure.
    pub async fn report_page(
        &self,
        id: Uuid,
        language: Option<ReportLanguage>,
    ) -> Result<String, NotificationError> {
        self.0.desk.page(id, language).await.map(|(_, html)| html)
    }

    /// The picture of a target of a report (JPEG), `None` when there is none.
    ///
    /// # Errors
    /// [`NotificationError::ReportNotFound`] or a store failure.
    pub async fn report_picture(
        &self,
        id: Uuid,
        index: usize,
    ) -> Result<Option<Bytes>, NotificationError> {
        self.0.desk.reports.picture(id, index).await
    }

    /// Delete a report. A page saved in the picture folder stays.
    ///
    /// # Errors
    /// [`NotificationError::ReportNotFound`] or a store failure.
    pub async fn delete_report(&self, id: Uuid) -> Result<(), NotificationError> {
        self.0.desk.reports.remove(id).await
    }

    /// How reports are written.
    #[must_use]
    pub fn report_settings(&self) -> ReportSettings {
        self.0.desk.settings.get()
    }

    /// Change how reports are written.
    ///
    /// # Errors
    /// [`NotificationError::Store`].
    pub async fn set_report_settings(
        &self,
        settings: ReportSettings,
    ) -> Result<(), NotificationError> {
        self.0.desk.settings.set(settings).await
    }

    /// The newest report, if any.
    #[must_use]
    pub fn latest_report(&self) -> Option<Arc<SessionReport>> {
        self.0.desk.reports.latest()
    }

    /// Close the current session by hand and store its report.
    ///
    /// # Errors
    /// [`NotificationError::NoSession`] when nothing worth a report is open.
    pub async fn close_report(&self) -> Result<Arc<SessionReport>, NotificationError> {
        let (reply, answer) = oneshot::channel();
        self.0
            .session
            .send(SessionCommand::Close(reply))
            .await
            .map_err(|_| NotificationError::Stopping)?;
        answer.await.map_err(|_| NotificationError::Stopping)?
    }

    /// Send a test message to one channel, once, without retries.
    ///
    /// # Errors
    /// [`NotificationError::NotFound`] or [`NotificationError::Delivery`].
    pub async fn test_channel(&self, id: Uuid) -> Result<(), NotificationError> {
        let record = self.channel(id)?;
        let message = Message::new(
            "Ferrosky test notification",
            "If you can read this, the channel works.",
            Severity::Info,
            "test",
            jiff::Timestamp::now(),
        );
        send_direct(
            &self.0.ledger,
            &record,
            &self.0.http,
            &self.0.options,
            &message,
            "test",
        )
        .await
        .map_err(|source| NotificationError::Delivery {
            channel: record.name,
            source,
        })
    }

    /// Send a stored report to `channels` (every enabled channel by default), once each.
    ///
    /// # Errors
    /// [`NotificationError::ReportNotFound`], [`NotificationError::NotFound`] for an unknown
    /// channel id, or [`NotificationError::Delivery`] when no channel accepted the message.
    pub async fn send_report(
        &self,
        id: Uuid,
        channels: Option<&[Uuid]>,
    ) -> Result<NotificationJobResult, NotificationError> {
        let report = self.report_details(id).await?;
        let targets: Vec<ChannelRecord> = match channels {
            Some(ids) => ids
                .iter()
                .map(|id| self.channel(*id))
                .collect::<Result<_, _>>()?,
            None => self.channels().into_iter().filter(|c| c.enabled).collect(),
        };
        let mut message = self.report_message(&report).await;
        if targets.iter().any(carries_files) {
            message.attachment = self.0.desk.attachment(id).await;
        }
        let mut result = NotificationJobResult {
            delivered: Vec::new(),
            failed: Vec::new(),
        };
        let mut first_error = None;
        for record in targets {
            match send_direct(
                &self.0.ledger,
                &record,
                &self.0.http,
                &self.0.options,
                &message,
                "report",
            )
            .await
            {
                Ok(()) => result.delivered.push(record.id),
                Err(error) => {
                    result.failed.push(NotificationJobFailure {
                        channel_id: record.id,
                        error: error.to_string(),
                        error_class: error.class().to_owned(),
                    });
                    first_error.get_or_insert((record.name, error));
                }
            }
        }
        match first_error {
            Some((channel, source)) if result.delivered.is_empty() => {
                Err(NotificationError::Delivery { channel, source })
            }
            _ => Ok(result),
        }
    }

    async fn report_message(&self, report: &SessionReport) -> Message {
        let language = self.report_settings().language;
        let mut message = Message::new(
            render::title(report, language),
            render::brief(report, language),
            Severity::Info,
            "sessionReport",
            report.closed_at.0,
        );
        if let Some(image) = report.last_image_id {
            message.image =
                tokio::time::timeout(self.0.options.request_timeout, (self.0.preview)(image))
                    .await
                    .ok()
                    .flatten();
        }
        message
    }
}

/// Maps bus events to queue entries.
struct Observer {
    rx: Subscription<Event>,
    mapper: Mapper,
    store: Arc<ChannelStore>,
    desk: Arc<ReportDesk>,
    ledger: Arc<Ledger>,
    queue: mpsc::Sender<Candidate>,
    window: Duration,
    seen: HashMap<(NotificationRule, String), jiff::Timestamp>,
    shutdown: CancellationToken,
}

impl Observer {
    async fn run(mut self) {
        use broadcast::error::RecvError;
        loop {
            tokio::select! {
                () = self.shutdown.cancelled() => break,
                received = self.rx.recv() => match received {
                    Ok(stamped) => self.handle(&stamped).await,
                    Err(RecvError::Lagged(missed)) => {
                        self.ledger.dropped.fetch_add(missed, Ordering::Relaxed);
                        tracing::warn!(missed, "the notification observer missed bus events");
                    }
                    Err(RecvError::Closed) => break,
                },
            }
        }
    }

    async fn handle(&mut self, stamped: &Stamped<Event>) {
        let candidate = match &stamped.event {
            Event::Notification(event) => match event.as_ref() {
                NotificationEvent::ReportCreated(summary) => {
                    self.report_candidate(summary.id, stamped.at).await
                }
                _ => None,
            },
            _ => self.mapper.map(stamped),
        };
        let Some(candidate) = candidate else { return };
        let listened = self
            .store
            .snapshot()
            .iter()
            .any(|c| c.enabled && c.rules.contains(&candidate.rule));
        if !listened {
            return;
        }
        let key = (candidate.rule, candidate.key.clone());
        let window = self.window.as_secs_f64();
        if let Some(last) = self.seen.get(&key)
            && (0.0..window).contains(&stamped.at.duration_since(*last).as_secs_f64())
        {
            self.ledger.coalesced.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if self.seen.len() > 256 {
            self.seen.retain(|_, at| {
                (0.0..window).contains(&stamped.at.duration_since(*at).as_secs_f64())
            });
        }
        self.seen.insert(key, stamped.at);
        match self.queue.try_send(candidate) {
            Ok(()) => {
                self.ledger.queued.fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {
                self.ledger.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    async fn report_candidate(&self, id: Uuid, at: jiff::Timestamp) -> Option<Candidate> {
        let report = self.desk.reports.full(id).await.ok()?;
        let language = self.desk.settings.get().language;
        Some(Candidate {
            rule: NotificationRule::SessionReport,
            key: id.to_string(),
            title: render::title(&report, language),
            body: render::brief(&report, language),
            severity: rules::severity(NotificationRule::SessionReport),
            at,
            image: report.last_image_id,
            report: Some(id),
        })
    }
}

/// Feeds the recorder and stores finished reports.
struct SessionTask {
    rx: Subscription<Event>,
    commands: mpsc::Receiver<SessionCommand>,
    recorder: Recorder,
    desk: Arc<ReportDesk>,
    preview: PreviewFn,
    picture_timeout: Duration,
    rig: RigFn,
    altitude: AltitudeFn,
    images: FolderFn,
    open_file: PathBuf,
    checkpoint: Duration,
    checkpoint_frame: Duration,
    resume_within: Duration,
    /// When the open session is written next, `None` while nothing changed.
    next_checkpoint: Option<tokio::time::Instant>,
    /// When the open session was written last.
    last_checkpoint: Option<tokio::time::Instant>,
    /// The frame that was last tried as picture of each target, and whether its picture is kept.
    kept: Vec<Option<(Uuid, bool)>>,
    bus: EventBus<Event>,
    clock: Arc<dyn Clock>,
    flush: FlushFn,
    sun_altitude: SunFn,
    dawn_check: Duration,
    was_dark: Option<bool>,
    shutdown: CancellationToken,
}

impl SessionTask {
    async fn run(mut self) {
        use broadcast::error::RecvError;
        self.resume().await;
        let mut dawn = tokio::time::interval(self.dawn_check.max(Duration::from_millis(10)));
        dawn.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let due = self.next_checkpoint;
            tokio::select! {
                () = self.shutdown.cancelled() => break,
                command = self.commands.recv() => match command {
                    Some(SessionCommand::Close(reply)) => {
                        let result = if self.recorder.has_content() {
                            self.close(ReportCloseReason::Manual).await
                        } else {
                            Err(NotificationError::NoSession)
                        };
                        let _ = reply.send(result);
                    }
                    None => break,
                },
                _ = dawn.tick() => self.check_dawn().await,
                () = async {
                    match due {
                        Some(due) => tokio::time::sleep_until(due).await,
                        None => std::future::pending().await,
                    }
                } => self.keep().await,
                received = self.rx.recv() => match received {
                    Ok(stamped) => {
                        if let Applied::Close(reason) = self.recorder.apply(&stamped) {
                            if let Err(error) = self.close(reason).await {
                                tracing::warn!(%error, "could not store the session report");
                            }
                        } else {
                            self.schedule(&stamped.event);
                        }
                    }
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "the session recorder missed bus events");
                    }
                    Err(RecvError::Closed) => break,
                },
            }
        }
        // The next start continues the session.
        self.keep().await;
    }

    /// Continue the session that was open when Ferrosky stopped, or store what there is of it.
    async fn resume(&mut self) {
        let Some(checkpoint) = keep::read_checkpoint(self.open_file.clone()).await else {
            return;
        };
        let now = self.clock.now();
        let gap = now.duration_since(checkpoint.at).as_secs_f64();
        if gap < self.resume_within.as_secs_f64() {
            tracing::info!(minutes = gap / 60.0, "continuing the open session");
            self.was_dark = checkpoint.was_dark;
            self.recorder.resume(checkpoint, now);
            return;
        }
        let pictures = checkpoint.pictures();
        let stored = match checkpoint.into_report(Uuid::now_v7()) {
            Some(report) => self.store(report, pictures).await.map(|_| ()),
            None => Ok(()),
        };
        match stored {
            Ok(()) => keep::remove_checkpoint(self.open_file.clone()).await,
            Err(error) => {
                tracing::warn!(%error, "could not store the report of the interrupted session");
            }
        }
    }

    /// Decide when the open session is written next.
    fn schedule(&mut self, event: &Event) {
        if !self.recorder.has_content() {
            return;
        }
        let now = tokio::time::Instant::now();
        let due = match event {
            // A frame is written at once, but quick frames together.
            Event::Imaging(ferrosky_imaging::ImagingEvent::Saved(_)) | Event::SequenceState(_) => {
                let soon = now + self.checkpoint_frame.min(Duration::from_millis(500));
                self.last_checkpoint
                    .map_or(soon, |last| soon.max(last + self.checkpoint_frame))
            }
            _ => now + self.checkpoint,
        };
        self.next_checkpoint = Some(self.next_checkpoint.map_or(due, |set| set.min(due)));
    }

    /// Write the open session.
    async fn keep(&mut self) {
        self.next_checkpoint = None;
        self.note_rig();
        if let Some(checkpoint) = self.recorder.checkpoint(self.clock.now(), self.was_dark) {
            keep::write_checkpoint(self.open_file.clone(), checkpoint).await;
            self.last_checkpoint = Some(tokio::time::Instant::now());
            self.keep_pictures().await;
        }
    }

    /// Keep the picture of every target whose sharpest frame changed. That becomes rare as a night
    /// goes on.
    async fn keep_pictures(&mut self) {
        let frames = self.recorder.pictures();
        self.kept.resize(frames.len(), None);
        for (index, frame) in frames.into_iter().enumerate().take(PICTURES_MAX) {
            let Some(id) = frame else { continue };
            if self.kept[index].is_some_and(|(tried, _)| tried == id) {
                continue;
            }
            let written = match self.preview(id).await {
                Some(jpeg) => keep::write_picture(&self.open_file, index, jpeg).await,
                None => false,
            };
            self.kept[index] = Some((id, written));
        }
    }

    /// The preview of a frame. One that takes too long is left out.
    async fn preview(&self, id: Uuid) -> Option<Bytes> {
        tokio::time::timeout(self.picture_timeout, (self.preview)(id))
            .await
            .ok()
            .flatten()
    }

    fn note_rig(&mut self) {
        if self.recorder.is_open() {
            let (profile, devices) = (self.rig)();
            self.recorder.add_rig(profile, devices);
        }
    }

    /// Wait for the save queue, take the late `image.saved` events, then store the report.
    async fn close(
        &mut self,
        reason: ReportCloseReason,
    ) -> Result<Arc<SessionReport>, NotificationError> {
        use broadcast::error::TryRecvError;
        (self.flush)().await;
        loop {
            match self.rx.try_recv() {
                Ok(stamped) => {
                    let _ = self.recorder.apply(&stamped);
                }
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        self.note_rig();
        let pictures = self.recorder.pictures();
        let report = self
            .recorder
            .finish(Uuid::now_v7(), self.clock.now(), reason)
            .ok_or(NotificationError::NoSession)?;
        let stored = self.store(report, pictures).await?;
        self.next_checkpoint = None;
        self.last_checkpoint = None;
        self.kept.clear();
        keep::remove_checkpoint(self.open_file.clone()).await;
        self.was_dark = None;
        Ok(stored)
    }

    /// Complete the details, store the report and tell the clients.
    async fn store(
        &self,
        mut report: SessionReport,
        frames: Vec<Option<Uuid>>,
    ) -> Result<Arc<SessionReport>, NotificationError> {
        let pictures = self.pictures(frames).await;
        if let Some(details) = report.details.take() {
            let (opened, closed) = (report.opened_at.0, report.closed_at.0);
            let mut details = self.altitudes(details, opened, closed).await?;
            for (index, target) in details.targets.iter_mut().enumerate() {
                target.picture = matches!(pictures.get(index), Some(Some(_)));
            }
            report.details = Some(details);
        }
        let stored = self.desk.reports.insert(report, pictures).await?;
        if self.desk.settings.get().save_page {
            self.save_page(stored.id).await;
        }
        self.bus.emit(Event::Notification(Arc::new(
            NotificationEvent::ReportCreated(reports::summary(&stored)),
        )));
        Ok(stored)
    }

    /// The pictures of the targets: the kept one of the sharpest frame, a new one, or the kept one
    /// of an earlier frame.
    async fn pictures(&self, frames: Vec<Option<Uuid>>) -> Vec<Option<Bytes>> {
        let mut out = Vec::with_capacity(frames.len());
        for (index, frame) in frames.into_iter().take(PICTURES_MAX).enumerate() {
            let Some(id) = frame else {
                out.push(None);
                continue;
            };
            let current = self.kept.get(index).copied().flatten() == Some((id, true));
            let mut picture = None;
            if !current {
                picture = self.preview(id).await;
            }
            if picture.is_none() {
                picture = keep::read_picture(&self.open_file, index).await;
            }
            out.push(picture);
        }
        out
    }

    async fn altitudes(
        &self,
        mut details: Box<ferrosky_proto::NightDetails>,
        opened: jiff::Timestamp,
        closed: jiff::Timestamp,
    ) -> Result<Box<ferrosky_proto::NightDetails>, NotificationError> {
        let altitude = self.altitude.clone();
        tokio::task::spawn_blocking(move || {
            let times = night::curve_times(opened, closed);
            for target in &mut details.targets {
                let (Some(ra), Some(dec)) = (target.ra_deg, target.dec_deg) else {
                    continue;
                };
                target.altitude = altitude(ra, dec, &times)
                    .unwrap_or_default()
                    .into_iter()
                    .zip(&times)
                    .map(
                        |((target_deg, moon_deg), at)| ferrosky_proto::NightAltitude {
                            at: ferrosky_proto::Timestamp(*at),
                            target_deg,
                            moon_deg,
                        },
                    )
                    .collect();
            }
            details
        })
        .await
        .map_err(|e| NotificationError::Store(e.to_string()))
    }

    async fn save_page(&self, id: Uuid) {
        let saved = match self.desk.page(id, None).await {
            Ok((report, html)) => {
                keep::save_page(self.images.clone(), keep::page_name(&report), html)
                    .await
                    .map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        };
        match saved {
            Ok(path) => tracing::info!(file = %path.display(), "saved the night report"),
            Err(error) => tracing::warn!(%error, "could not save the page of the night report"),
        }
    }

    /// A session that was open while the Sun was below -18 degrees ends when it rises above.
    async fn check_dawn(&mut self) {
        if !self.recorder.is_open() {
            self.was_dark = None;
            return;
        }
        let now = self.clock.now();
        let probe = self.sun_altitude.clone();
        let Ok(Some(altitude)) = tokio::task::spawn_blocking(move || probe(now)).await else {
            return;
        };
        let dark = altitude < -18.0;
        let dawn = self.was_dark == Some(true) && !dark;
        self.was_dark = Some(dark);
        if !dawn {
            return;
        }
        if self.recorder.has_content() {
            if let Err(error) = self.close(ReportCloseReason::Dawn).await {
                tracing::warn!(%error, "could not store the dawn report");
            }
        } else {
            self.recorder.discard();
            self.was_dark = None;
        }
    }
}
