// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The notification service on a bus with a manual clock and local fake servers.

use super::*;
use crate::jobs::{JobEvent, JobProgressData, JobSnapshot, JobStateKind};
use crate::prompt::{Prompt, PromptEvent, PromptKind};
use axum::{
    Router,
    body::Bytes as AxBytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    routing::any,
};
use ferrosky_core::clock::ManualClock;
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::meta::{ImageMetadata, ImageType};
use ferrosky_equipment::EquipmentEvent;
use ferrosky_imaging::history::ImageStarMetrics;
use ferrosky_imaging::{ImageRecord, ImagingEvent};
use ferrosky_proto::{
    ChannelSettingsInput, DeliveryOutcome, NotificationChannelInput, NotificationSecretInput,
};
use ferrosky_sequencer::runtime::{NodeState, NodeStatus, RunStatus};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU8, AtomicUsize};
use std::time::Instant;

const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0xFF, 0xD9];

#[derive(Clone, Debug)]
struct Seen {
    method: Method,
    path: String,
    title: String,
    body: AxBytes,
}

#[derive(Clone)]
struct FakeState {
    seen: Arc<Mutex<Vec<Seen>>>,
    statuses: Arc<Vec<u16>>,
    delay: Duration,
}

struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    fn count(&self) -> usize {
        self.seen.lock().len()
    }
    fn all(&self) -> Vec<Seen> {
        self.seen.lock().clone()
    }
}

async fn record(
    State(state): State<FakeState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: AxBytes,
) -> StatusCode {
    let n = {
        let mut seen = state.seen.lock();
        seen.push(Seen {
            method,
            path: uri.path().to_owned(),
            title: headers
                .get("title")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned(),
            body,
        });
        seen.len() - 1
    };
    if !state.delay.is_zero() {
        tokio::time::sleep(state.delay).await;
    }
    let status = state.statuses[n.min(state.statuses.len() - 1)];
    StatusCode::from_u16(status).unwrap()
}

async fn fake(statuses: &[u16], delay: Duration) -> Fake {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let state = FakeState {
        seen: seen.clone(),
        statuses: Arc::new(statuses.to_vec()),
        delay,
    };
    let app = Router::new().fallback(any(record)).with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Fake { url, seen }
}

struct Harness {
    svc: NotificationService,
    bus: EventBus<Event>,
    clock: Arc<ManualClock>,
    data: PathBuf,
    shutdown: CancellationToken,
    /// 0 unsafe, 1 safe, 2 unknown.
    safe: Arc<AtomicU8>,
    sun: Arc<Mutex<f64>>,
    flushes: Arc<AtomicUsize>,
    #[allow(dead_code, reason = "keeps the temporary directory alive")]
    dir_guard: Option<tempfile::TempDir>,
}

fn fast() -> NotificationOptions {
    NotificationOptions {
        retry_delays: vec![
            Duration::from_millis(20),
            Duration::from_millis(40),
            Duration::from_millis(60),
        ],
        request_timeout: Duration::from_secs(3),
        dawn_check: Duration::from_millis(20),
        ..NotificationOptions::default()
    }
}

async fn harness(options: NotificationOptions) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let mut h = harness_in(data, options).await;
    h.dir_guard = Some(dir);
    h
}

async fn harness_in(data: PathBuf, options: NotificationOptions) -> Harness {
    harness_with(data, options, true).await
}

/// `frames` is false when the frames of the session are no longer in memory.
async fn harness_with(data: PathBuf, options: NotificationOptions, frames: bool) -> Harness {
    let clock = Arc::new(ManualClock::new("2026-12-21T22:00:00Z".parse().unwrap()));
    let bus = EventBus::<Event>::new(65_536, clock.clone());
    let shutdown = CancellationToken::new();
    let safe = Arc::new(AtomicU8::new(1));
    let probe = safe.clone();
    let sun = Arc::new(Mutex::new(-30.0));
    let sun_probe = sun.clone();
    let flushes = Arc::new(AtomicUsize::new(0));
    let flush_count = flushes.clone();
    let svc = NotificationService::start(NotificationDeps {
        data: data.clone(),
        bus: bus.clone(),
        clock: clock.clone(),
        http: reqwest::Client::new(),
        shutdown: shutdown.clone(),
        safety: Arc::new(move || match probe.load(Ordering::SeqCst) {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }),
        preview: Arc::new(move |_| {
            Box::pin(async move { frames.then(|| Bytes::from_static(JPEG)) })
        }),
        flush: Arc::new(move || {
            flush_count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        }),
        sun_altitude: Arc::new(move |_| Some(*sun_probe.lock())),
        step: Arc::new(|_| None),
        rig: Arc::new(|| {
            let camera = ferrosky_proto::NightDevice {
                kind: "camera".into(),
                name: "Test camera".into(),
            };
            (Some("Test rig".into()), vec![camera])
        }),
        altitude: Arc::new(|_, _, times| Some(times.iter().map(|_| (45.0, None)).collect())),
        images: {
            let folder = data.join("images");
            Arc::new(move || folder.clone())
        },
        options,
    })
    .await
    .unwrap();
    Harness {
        svc,
        bus,
        clock,
        data,
        shutdown,
        safe,
        sun,
        flushes,
        dir_guard: None,
    }
}

async fn until(what: &str, condition: impl Fn() -> bool) {
    for _ in 0..250 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

fn channel(url: &str, name: &str, rules: &[NotificationRule]) -> NotificationChannelInput {
    NotificationChannelInput {
        name: name.into(),
        enabled: None,
        rules: Some(rules.to_vec()),
        settings: ChannelSettingsInput::Ntfy {
            server: Some(url.to_owned()),
            topic: "astro".into(),
            token: Some(NotificationSecretInput::Value("tk-secret".into())),
        },
    }
}

fn light(target: &str, filter: &str, seconds: u64, hfr: f64, stars: u32) -> Event {
    image(target, filter, seconds, hfr, stars, ImageType::Light)
}

fn image(
    target: &str,
    filter: &str,
    seconds: u64,
    hfr: f64,
    stars: u32,
    image_type: ImageType,
) -> Event {
    Event::Imaging(ImagingEvent::Saved(Arc::new(ImageRecord {
        id: Uuid::now_v7(),
        captured_at: jiff::Timestamp::UNIX_EPOCH,
        image_type,
        exposure: Duration::from_secs(seconds),
        filter: Some(filter.to_owned()),
        target_name: Some(target.to_owned()),
        camera_name: "cam".into(),
        width: 10,
        height: 10,
        binning: 1,
        gain: None,
        offset: None,
        sensor_temperature_c: None,
        stats: None,
        stars: Some(ImageStarMetrics {
            count: stars,
            hfr_px: Some(hfr),
            fwhm_px: None,
            eccentricity: None,
        }),
        saved: true,
        file: None,
        meta: Arc::new(ImageMetadata::default()),
    })))
}

fn prompt(n: usize) -> Event {
    Event::Prompt(PromptEvent::Opened(Prompt {
        id: Uuid::now_v7(),
        kind: PromptKind::Confirm,
        title: format!("Prompt {n}"),
        message: "Please confirm".into(),
        options: vec!["OK".into()],
        default_option: 0,
        expires_at: jiff::Timestamp::UNIX_EPOCH,
    }))
}

fn failed_job(kind: &'static str) -> Event {
    Event::Job(JobEvent::Finished(JobSnapshot {
        id: Uuid::now_v7(),
        kind,
        state: JobStateKind::Failed,
        progress: JobProgressData::default(),
        resources: vec![],
        created_at: jiff::Timestamp::UNIX_EPOCH,
        started_at: None,
        finished_at: None,
        outcome: Some(crate::jobs::JobOutcome::Failed {
            kind: ferrosky_core::error::ErrorKind::Driver,
            message: "boom".into(),
            extra: serde_json::Map::new(),
        }),
    }))
}

#[tokio::test]
async fn a_sequence_failure_and_unsafe_conditions_deliver_exactly_once_each() {
    let server = fake(&[200], Duration::ZERO).await;
    let h = harness(fast()).await;
    h.svc
        .create_channel(&channel(
            &server.url,
            "Phone",
            &[
                NotificationRule::SequenceFailed,
                NotificationRule::SafetyUnsafe,
            ],
        ))
        .await
        .unwrap();

    let mut state = NodeState::new(NodeStatus::Failed, 1);
    state.error = Some("camera lost".into());
    h.bus.emit(Event::SequenceNode {
        id: Uuid::now_v7(),
        state,
    });
    h.bus.emit(Event::SequenceState(RunStatus::Failed));
    // A repeat inside the window is merged.
    h.bus.emit(Event::SequenceState(RunStatus::Failed));
    until("the sequence message", || server.count() == 1).await;

    h.safe.store(0, Ordering::SeqCst);
    h.bus.emit(Event::DeviceState(DeviceKind::SafetyMonitor));
    h.bus.emit(Event::DeviceState(DeviceKind::SafetyMonitor));
    until("the safety message", || server.count() == 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let seen = server.all();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].path, "/astro");
    assert_eq!(seen[0].title, "Sequence failed");
    assert_eq!(String::from_utf8_lossy(&seen[0].body), "camera lost");
    assert_eq!(seen[1].title, "Conditions are unsafe");
    let counters = h.svc.counters();
    assert_eq!(
        (counters.queued, counters.delivered),
        (2, 2),
        "{counters:?}"
    );
    assert_eq!(counters.coalesced, 1);
    // The window is over: the same rule delivers again.
    h.clock.advance(Duration::from_secs(61));
    h.bus.emit(Event::SequenceState(RunStatus::Failed));
    until("a message after the window", || server.count() == 3).await;

    let page = h.svc.deliveries(10, None).unwrap();
    assert_eq!(page.items.len(), 3);
    assert!(
        page.items
            .iter()
            .all(|d| d.outcome == DeliveryOutcome::Delivered)
    );
    assert_eq!(page.items[0].rule, "sequenceFailed");
}

#[tokio::test]
async fn disabled_channels_and_unlisted_rules_receive_nothing() {
    let server = fake(&[200], Duration::ZERO).await;
    let h = harness(fast()).await;
    let mut input = channel(&server.url, "Quiet", &[NotificationRule::SequenceFinished]);
    h.svc.create_channel(&input).await.unwrap();
    input.name = "Off".into();
    input.enabled = Some(false);
    input.rules = Some(vec![NotificationRule::JobFailed]);
    h.svc.create_channel(&input).await.unwrap();
    h.bus.emit(failed_job("camera.capture"));
    h.bus.emit(Event::SequenceState(RunStatus::Failed));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server.count(), 0);
    assert_eq!(h.svc.counters().queued, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flood_leaves_the_bus_alone_and_is_counted_as_dropped() {
    let server = fake(&[200], Duration::from_millis(100)).await;
    let h = harness(fast()).await;
    h.svc
        .create_channel(&channel(
            &server.url,
            "Phone",
            &[NotificationRule::PromptOpened],
        ))
        .await
        .unwrap();
    let mut watcher = h.bus.subscribe();
    let started = Instant::now();
    for n in 0..1000 {
        h.bus.emit(prompt(n));
    }
    // Emitting never waits for a subscriber, however slow the delivery is.
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "emitting took {:?}",
        started.elapsed()
    );
    until("every event was judged", || {
        let c = h.svc.counters();
        c.queued + c.dropped + c.coalesced == 1000
    })
    .await;
    let counters = h.svc.counters();
    assert!(counters.queued <= 64 + 8 + 8, "{counters:?}");
    assert!(counters.dropped >= 900, "{counters:?}");
    assert_eq!(counters.coalesced, 0);
    // Other bus subscribers saw all 1000 events.
    let mut seen = 0;
    while let Ok(event) = watcher.try_recv() {
        // The first deliveries are already reported on the same bus.
        seen += usize::from(matches!(event.event, Event::Prompt(_)));
    }
    assert_eq!(seen, 1000);
    until("the queued messages were delivered", || {
        let c = h.svc.counters();
        c.delivered + c.failed == c.queued
    })
    .await;
}

#[tokio::test]
async fn failed_attempts_retry_and_the_last_failure_is_published() {
    let flaky = fake(&[503, 503, 200], Duration::ZERO).await;
    let down = fake(&[500], Duration::ZERO).await;
    let h = harness(fast()).await;
    h.svc
        .create_channel(&channel(
            &flaky.url,
            "Flaky",
            &[NotificationRule::ImageSaveFailed],
        ))
        .await
        .unwrap();
    h.svc
        .create_channel(&channel(
            &down.url,
            "Down",
            &[NotificationRule::ImageSaveFailed],
        ))
        .await
        .unwrap();
    let mut events = h.bus.subscribe();
    h.bus.emit(Event::Imaging(ImagingEvent::SaveFailed {
        id: Uuid::now_v7(),
        error: "disk full".into(),
    }));
    until("both channels settled", || {
        let c = h.svc.counters();
        c.delivered == 1 && c.failed == 1
    })
    .await;
    assert_eq!(flaky.count(), 3);
    assert_eq!(down.count(), 4, "one attempt and three retries");
    let page = h.svc.deliveries(10, None).unwrap();
    let flaky_entry = page
        .items
        .iter()
        .find(|d| d.channel_name == "Flaky")
        .unwrap();
    assert_eq!(
        (flaky_entry.outcome, flaky_entry.attempts),
        (DeliveryOutcome::Delivered, 3)
    );
    let down_entry = page
        .items
        .iter()
        .find(|d| d.channel_name == "Down")
        .unwrap();
    assert_eq!(
        (down_entry.outcome, down_entry.attempts),
        (DeliveryOutcome::Failed, 4)
    );
    assert_eq!(down_entry.error_class.as_deref(), Some("unavailable"));
    assert!(!down_entry.error.as_deref().unwrap().contains("tk-secret"));
    let mut failed_events = 0;
    while let Ok(stamped) = events.try_recv() {
        if let Event::Notification(event) = stamped.event
            && matches!(*event, NotificationEvent::Failed(_))
        {
            failed_events += 1;
        }
    }
    assert_eq!(failed_events, 1);
}

#[tokio::test]
async fn a_rejection_is_not_retried() {
    let server = fake(&[403], Duration::ZERO).await;
    let h = harness(fast()).await;
    h.svc
        .create_channel(&channel(
            &server.url,
            "Phone",
            &[NotificationRule::ImageSaveFailed],
        ))
        .await
        .unwrap();
    h.bus.emit(Event::Imaging(ImagingEvent::SaveFailed {
        id: Uuid::now_v7(),
        error: "x".into(),
    }));
    until("the failure", || h.svc.counters().failed == 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn the_channel_test_reports_success_and_a_typed_failure() {
    let server = fake(&[200], Duration::ZERO).await;
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let h = harness(fast()).await;
    let good = h
        .svc
        .create_channel(&channel(&server.url, "Good", &[]))
        .await
        .unwrap();
    let bad = h
        .svc
        .create_channel(&channel(&closed, "Closed", &[]))
        .await
        .unwrap();
    h.svc.test_channel(good.id).await.unwrap();
    assert_eq!(server.all()[0].title, "Ferrosky test notification");
    let Err(NotificationError::Delivery { channel, source }) = h.svc.test_channel(bad.id).await
    else {
        panic!("expected a delivery error");
    };
    assert_eq!(channel, "Closed");
    assert!(matches!(source, NotifyError::Connect(_)), "{source:?}");
    assert!(matches!(
        h.svc.test_channel(Uuid::now_v7()).await,
        Err(NotificationError::NotFound(_))
    ));
}

#[tokio::test]
async fn secrets_stay_out_of_views_debug_output_and_the_history() {
    let server = fake(&[200], Duration::ZERO).await;
    let h = harness(fast()).await;
    let record = h
        .svc
        .create_channel(&channel(
            &server.url,
            "Phone",
            &[NotificationRule::ImageSaveFailed],
        ))
        .await
        .unwrap();
    for text in [
        serde_json::to_string(&record.view()).unwrap(),
        format!("{record:?}"),
        format!("{:?}", h.svc.channels()),
    ] {
        assert!(!text.contains("tk-secret"), "{text}");
    }
    h.svc.test_channel(record.id).await.unwrap();
    let history = serde_json::to_string(&h.svc.deliveries(10, None).unwrap()).unwrap();
    assert!(!history.contains("tk-secret"));
    // The file holds it for the daemon, and nothing else does.
    let file = std::fs::read_to_string(h.data.join("notifications.toml")).unwrap();
    assert!(file.contains("tk-secret"));
}

#[tokio::test]
async fn deliveries_page_newest_first_with_a_cursor() {
    let server = fake(&[200], Duration::ZERO).await;
    let h = harness(fast()).await;
    let record = h
        .svc
        .create_channel(&channel(&server.url, "Phone", &[]))
        .await
        .unwrap();
    for _ in 0..5 {
        h.svc.test_channel(record.id).await.unwrap();
    }
    let first = h.svc.deliveries(2, None).unwrap();
    assert_eq!(first.items.len(), 2);
    let cursor = first.next_cursor.clone().unwrap();
    let second = h.svc.deliveries(2, Some(&cursor)).unwrap();
    assert_eq!(second.items.len(), 2);
    assert!(second.items[0].id.parse::<u64>().unwrap() < first.items[1].id.parse::<u64>().unwrap());
    let last = h.svc.deliveries(2, second.next_cursor.as_deref()).unwrap();
    assert_eq!((last.items.len(), last.next_cursor), (1, None));
    assert!(matches!(
        h.svc.deliveries(2, Some("x")),
        Err(NotificationError::CursorInvalid)
    ));
}

/// A run of one target with two filters, closed by the end of the sequence.
fn two_filter_run(h: &Harness) {
    h.bus.emit(Event::SequenceState(RunStatus::Running));
    h.bus.emit(light("M 31", "L", 60, 2.0, 100));
    h.bus.emit(light("M 31", "L", 60, 3.0, 120));
    h.bus.emit(light("M 31", "Ha", 300, 2.5, 80));
    h.bus.emit(image("M 31", "L", 5, 1.0, 5, ImageType::Dark));
    h.bus.emit(Event::SequenceState(RunStatus::Finished));
}

#[tokio::test]
async fn a_finished_sequence_stores_a_report_and_delivers_it_once_with_a_jpeg() {
    let server = fake(&[200], Duration::ZERO).await;
    let h = harness(fast()).await;
    h.svc
        .create_channel(&channel(
            &server.url,
            "Phone",
            &[NotificationRule::SessionReport],
        ))
        .await
        .unwrap();
    let mut events = h.bus.subscribe();
    two_filter_run(&h);
    until("the report", || h.svc.latest_report().is_some()).await;
    until("the delivery", || server.count() == 1).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(server.count(), 1, "exactly one delivery");
    assert!(
        h.flushes.load(Ordering::SeqCst) >= 1,
        "the save queue is drained first"
    );

    let report = h.svc.latest_report().unwrap();
    assert_eq!(report.close_reason, ReportCloseReason::SequenceFinished);
    assert_eq!(report.sequence_runs, 1);
    assert_eq!(report.totals.images, 4);
    assert_eq!(report.totals.lights, 3);
    assert!((report.totals.exposure_s - 420.0).abs() < 1e-9);
    let filters = &report.targets[0].filters;
    assert_eq!(
        filters
            .iter()
            .map(|f| (f.filter.clone().unwrap(), f.frames, f.exposure_s))
            .collect::<Vec<_>>(),
        [("L".to_owned(), 2, 120.0), ("Ha".to_owned(), 1, 300.0)]
    );
    assert!(report.last_image_id.is_some());

    let seen = &server.all()[0];
    assert_eq!(seen.method, Method::PUT, "the picture goes as the body");
    assert_eq!(&seen.body[..], JPEG);
    assert_eq!(seen.title, "Night report: M 31");

    let mut created = 0;
    while let Ok(stamped) = events.try_recv() {
        if let Event::Notification(event) = stamped.event
            && matches!(*event, NotificationEvent::ReportCreated(_))
        {
            created += 1;
        }
    }
    assert_eq!(created, 1);
}

#[tokio::test]
async fn reports_survive_a_restart_and_only_the_newest_are_kept() {
    let mut options = fast();
    options.keep_reports = 3;
    let h = harness(options.clone()).await;
    let mut ids = Vec::new();
    for _ in 0..5 {
        two_filter_run(&h);
        let before = ids.len();
        until("a new report", || {
            h.svc.reports(50, None).unwrap().items.len() > before.min(2)
                && h.svc.latest_report().is_some_and(|r| !ids.contains(&r.id))
        })
        .await;
        ids.push(h.svc.latest_report().unwrap().id);
        h.clock.advance(Duration::from_secs(1));
    }
    let page = h.svc.reports(50, None).unwrap();
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.items[0].id, *ids.last().unwrap(), "newest first");
    // One file and one folder with the details and the pictures per report.
    let files = std::fs::read_dir(h.data.join("reports")).unwrap().count();
    assert_eq!(files, 6);

    h.shutdown.cancel();
    let again = harness_in(h.data.clone(), options).await;
    let reloaded = again.svc.reports(50, None).unwrap();
    assert_eq!(
        reloaded.items.iter().map(|r| r.id).collect::<Vec<_>>(),
        page.items.iter().map(|r| r.id).collect::<Vec<_>>()
    );
    let full = again.svc.report(page.items[0].id).unwrap();
    assert_eq!(full.totals.lights, 3);
    // Cursor paging of the stored reports.
    let first = again.svc.reports(2, None).unwrap();
    let rest = again.svc.reports(2, first.next_cursor.as_deref()).unwrap();
    assert_eq!(
        (first.items.len(), rest.items.len(), rest.next_cursor),
        (2, 1, None)
    );
}

#[tokio::test]
async fn a_report_can_be_closed_by_hand_but_not_when_empty() {
    let h = harness(fast()).await;
    assert!(matches!(
        h.svc.close_report().await,
        Err(NotificationError::NoSession)
    ));
    // A snapshot opens nothing; a light frame opens a session.
    h.bus
        .emit(image("M 42", "L", 1, 1.0, 1, ImageType::Snapshot));
    h.bus.emit(light("M 42", "L", 30, 2.0, 50));
    h.bus.emit(Event::Equipment(EquipmentEvent::FlipStarted));
    h.bus.emit(Event::Equipment(EquipmentEvent::FlipFinished));
    h.bus.emit(failed_job("autofocus.run"));
    h.bus.emit(Event::Imaging(ImagingEvent::SaveFailed {
        id: Uuid::now_v7(),
        error: "full".into(),
    }));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let report = h.svc.close_report().await.unwrap();
    assert_eq!(report.close_reason, ReportCloseReason::Manual);
    assert_eq!(report.totals.lights, 1);
    assert_eq!((report.flips.started, report.flips.finished), (1, 1));
    assert_eq!(report.autofocus.failed, 1);
    assert_eq!(report.safety.save_failures, 1);
    assert_eq!(report.timeline.len(), 3);
    assert!(matches!(
        h.svc.close_report().await,
        Err(NotificationError::NoSession)
    ));
}

#[tokio::test]
async fn an_open_session_closes_at_astronomical_dawn() {
    let h = harness(fast()).await;
    h.bus.emit(Event::SequenceState(RunStatus::Running));
    h.bus.emit(light("M 42", "L", 30, 2.0, 50));
    // Dark first, then the Sun rises above -18 degrees.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(h.svc.latest_report().is_none());
    *h.sun.lock() = -10.0;
    until("the dawn report", || h.svc.latest_report().is_some()).await;
    assert_eq!(
        h.svc.latest_report().unwrap().close_reason,
        ReportCloseReason::Dawn
    );
}

#[tokio::test]
async fn send_report_delivers_to_chosen_channels_and_fails_when_none_accepts() {
    let server = fake(&[200], Duration::ZERO).await;
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let h = harness(fast()).await;
    let good = h
        .svc
        .create_channel(&channel(&server.url, "Good", &[]))
        .await
        .unwrap();
    let bad = h
        .svc
        .create_channel(&channel(&closed, "Closed", &[]))
        .await
        .unwrap();
    two_filter_run(&h);
    until("the report", || h.svc.latest_report().is_some()).await;
    let id = h.svc.latest_report().unwrap().id;

    let result = h.svc.send_report(id, None).await.unwrap();
    assert_eq!(result.delivered, [good.id]);
    assert_eq!(result.failed.len(), 1);
    assert_eq!(result.failed[0].channel_id, bad.id);
    assert_eq!(result.failed[0].error_class, "connect");
    assert_eq!(&server.all()[0].body[..], JPEG);

    let Err(NotificationError::Delivery { channel, .. }) =
        h.svc.send_report(id, Some(&[bad.id])).await
    else {
        panic!("expected a delivery error");
    };
    assert_eq!(channel, "Closed");
    assert!(matches!(
        h.svc.send_report(Uuid::now_v7(), None).await,
        Err(NotificationError::ReportNotFound(_))
    ));
}

/// The night report with everything around it: details, pictures, page, history and deletion.
#[tokio::test]
async fn a_night_report_has_details_pictures_a_page_and_the_earlier_nights() {
    let h = harness(fast()).await;
    let now = h.clock.now();
    let night = |filter: &str| {
        let Event::Imaging(ImagingEvent::Saved(record)) = light("M 31", filter, 60, 2.0, 100)
        else {
            unreachable!()
        };
        let mut record = (*record).clone();
        record.captured_at = now;
        Event::Imaging(ImagingEvent::Saved(Arc::new(record)))
    };
    h.bus.emit(night("L"));
    h.clock.advance(Duration::from_secs(100));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let first = h.svc.close_report().await.unwrap();
    h.bus.emit(night("l"));
    h.bus.emit(night("Ha"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let id = h.svc.close_report().await.unwrap().id;

    assert!(h.svc.report(id).unwrap().details.is_none());
    let report = h.svc.report_details(id).await.unwrap();
    let details = report.details.as_deref().unwrap();
    assert_eq!(details.profile.as_deref(), Some("Test rig"));
    assert_eq!(details.devices[0].name, "Test camera");
    assert_eq!(details.frames.len(), 2);
    let target = &details.targets[0];
    assert!(target.picture);
    assert_eq!(target.history.len(), 1);
    assert_eq!(target.history[0].report_id, first.id);
    assert!((target.total_exposure_s - 180.0).abs() < 1e-9);
    assert_eq!(target.total_by_filter.len(), 2, "{target:?}");

    let picture = h.svc.report_picture(id, 0).await.unwrap().unwrap();
    assert_eq!(&picture[..], JPEG);
    assert!(h.svc.report_picture(id, 1).await.unwrap().is_none());

    let page = h
        .svc
        .report_page(id, Some(ReportLanguage::De))
        .await
        .unwrap();
    assert!(page.contains("Nachtbericht") && page.contains("data:image/jpeg;base64,"));
    assert!(page.contains("Test camera"));
    let saved = std::fs::read_dir(h.data.join("images/Reports"))
        .unwrap()
        .count();
    assert!(saved >= 1, "the pages are in the picture folder");

    h.svc.delete_report(id).await.unwrap();
    assert!(matches!(
        h.svc.report(id),
        Err(NotificationError::ReportNotFound(_))
    ));
    assert!(!h.data.join("reports").join(id.to_string()).exists());
}

#[tokio::test]
async fn an_open_session_survives_a_crash() {
    let mut options = fast();
    options.checkpoint_frame = Duration::from_millis(20);
    let h = harness(options.clone()).await;
    h.bus.emit(Event::SequenceState(RunStatus::Running));
    h.bus.emit(light("M 42", "L", 30, 2.0, 50));
    let open = h.data.join("session-open.json");
    until("the checkpoint", || open.exists()).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    // A crash keeps the file but runs no more code: take a copy before the clean shutdown.
    let kept = std::fs::read(&open).unwrap();
    let picture = h.data.join("session-open/0.jpg");
    until("the kept picture", || picture.exists()).await;
    assert_eq!(std::fs::read(&picture).unwrap(), JPEG);
    h.shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("session-open.json"), &kept).unwrap();
    let again = harness_in(dir.path().to_path_buf(), options.clone()).await;
    again.bus.emit(light("M 42", "L", 30, 2.0, 50));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let report = again.svc.close_report().await.unwrap();
    assert_eq!(report.totals.lights, 2);
    assert_eq!(report.sequence_runs, 1);
    assert_eq!(report.timeline[0].kind, "interrupted");
    assert!(!dir.path().join("session-open.json").exists());

    // Days later it is not continued, but its report is there.
    options.resume_within = Duration::ZERO;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("session-open.json"), &kept).unwrap();
    std::fs::create_dir(dir.path().join("session-open")).unwrap();
    std::fs::write(dir.path().join("session-open/0.jpg"), b"kept").unwrap();
    let later = harness_with(dir.path().to_path_buf(), options, false).await;
    until("the late report", || later.svc.latest_report().is_some()).await;
    let report = later.svc.latest_report().unwrap();
    assert_eq!(report.close_reason, ReportCloseReason::SequenceFailed);
    assert_eq!(report.totals.lights, 1);
    let picture = later.svc.report_picture(report.id, 0).await.unwrap();
    assert_eq!(picture.as_deref(), Some(&b"kept"[..]));
    until("the end of the kept pictures", || {
        !dir.path().join("session-open").exists()
    })
    .await;
}

#[tokio::test]
async fn report_settings_are_kept() {
    let h = harness(fast()).await;
    assert!(h.svc.report_settings().save_page);
    let settings = ReportSettings {
        language: ReportLanguage::De,
        save_page: false,
        attach_page: false,
    };
    h.svc.set_report_settings(settings).await.unwrap();
    let again = harness_in(h.data.clone(), fast()).await;
    assert_eq!(again.svc.report_settings(), settings);
}
