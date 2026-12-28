// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Logging: console, daily files (7 kept), journald (Linux under systemd) and a 5000-entry ring
//! that backs `GET /system/logs` and the WS `log` topic.

use crate::config::LogConfig;
use crate::paths::Paths;
use ferrosky_proto::Timestamp;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::broadcast;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, Registry, reload};

/// Ring capacity.
pub const RING_CAPACITY: usize = 5000;

/// One captured log event.
#[derive(Debug, Clone)]
pub struct LogRecord {
    /// Monotonic sequence number (starts at 1).
    pub seq: u64,
    /// Event time.
    pub at: Timestamp,
    /// Severity.
    pub level: Level,
    /// Module path / target.
    pub target: String,
    /// The formatted message.
    pub message: String,
    /// Structured fields other than `message`.
    pub fields: serde_json::Map<String, serde_json::Value>,
}

struct Shared {
    ring: Mutex<VecDeque<LogRecord>>,
    seq: AtomicU64,
    tx: broadcast::Sender<LogRecord>,
    capacity: usize,
}

impl Shared {
    fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            ring: Mutex::new(VecDeque::with_capacity(capacity.min(1024))),
            seq: AtomicU64::new(0),
            tx: broadcast::channel(1024).0,
            capacity,
        })
    }

    fn push(
        &self,
        level: Level,
        target: &str,
        message: String,
        fields: serde_json::Map<String, serde_json::Value>,
    ) {
        let mut ring = self.ring.lock();
        let rec = LogRecord {
            seq: self.seq.fetch_add(1, Ordering::Relaxed) + 1,
            at: Timestamp::now(),
            level,
            target: target.to_owned(),
            message,
            fields,
        };
        if ring.len() >= self.capacity {
            ring.pop_front();
        }
        ring.push_back(rec.clone());
        let _ = self.tx.send(rec);
    }
}

/// Handle to the live logging system.
#[derive(Clone)]
pub struct LogHandle {
    shared: Arc<Shared>,
    reload: Option<reload::Handle<EnvFilter, Registry>>,
    /// The configuration file or `RUST_LOG` names the filter, so the profile does not.
    fixed: bool,
    _guard: Option<Arc<tracing_appender::non_blocking::WorkerGuard>>,
}

impl LogHandle {
    /// Change the filter at runtime (`info`, `debug`, or a full `EnvFilter` directive).
    pub fn set_level(&self, level: &str) -> Result<(), String> {
        let filter = EnvFilter::try_new(level).map_err(|e| e.to_string())?;
        match &self.reload {
            Some(h) => h.reload(filter).map_err(|e| e.to_string()),
            None => Err("logging is not active in this process".into()),
        }
    }

    /// Use the level of the active profile, unless the operator set one.
    pub(crate) fn follow_profile(&self, level: &str) {
        if self.fixed || self.reload.is_none() {
            return;
        }
        if let Err(error) = self.set_level(&profile_filter(level)) {
            tracing::warn!(%error, level, "the log level of the profile was not applied");
        }
    }

    /// Entries at `min_level` or more severe, newest first. `after` is the cursor returned by a
    /// previous call (continue with strictly older entries). The second value is the next cursor,
    /// `None` when the end was reached.
    #[must_use]
    pub fn entries(
        &self,
        min_level: Level,
        after: Option<u64>,
        limit: usize,
    ) -> (Vec<LogRecord>, Option<u64>) {
        let ring = self.shared.ring.lock();
        let mut iter = ring
            .iter()
            .rev()
            .filter(|r| r.level <= min_level && after.is_none_or(|a| r.seq < a));
        let out: Vec<LogRecord> = iter.by_ref().take(limit).cloned().collect();
        let next = if out.len() == limit && iter.next().is_some() {
            out.last().map(|r| r.seq)
        } else {
            None
        };
        (out, next)
    }

    /// Live feed of new records.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<LogRecord> {
        self.shared.tx.subscribe()
    }
}

#[derive(Default)]
struct FieldVisitor {
    message: String,
    fields: serde_json::Map<String, serde_json::Value>,
}

impl Visit for FieldVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.fields
                .insert(field.name().to_owned(), format!("{value:?}").into());
        }
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            value.clone_into(&mut self.message);
        } else {
            self.fields.insert(field.name().to_owned(), value.into());
        }
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.fields.insert(field.name().to_owned(), value.into());
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.fields.insert(field.name().to_owned(), value.into());
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.fields.insert(field.name().to_owned(), value.into());
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.fields.insert(field.name().to_owned(), value.into());
    }
}

struct RingLayer(Arc<Shared>);

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for RingLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut v = FieldVisitor::default();
        event.record(&mut v);
        let meta = event.metadata();
        self.0
            .push(*meta.level(), meta.target(), v.message, v.fields);
    }
}

type Base = tracing_subscriber::layer::Layered<reload::Layer<EnvFilter, Registry>, Registry>;

/// Libraries stay at `info`: their details would hide what Ferrosky does.
fn profile_filter(level: &str) -> String {
    match level {
        "debug" | "trace" => format!("info,ferrosky={level}"),
        other => other.to_owned(),
    }
}

/// Whether the file or the environment names a usable filter.
fn is_fixed(cfg: &LogConfig) -> bool {
    cfg.level
        .as_deref()
        .is_some_and(|level| EnvFilter::try_new(level).is_ok())
        || EnvFilter::try_from_default_env().is_ok()
}

fn initial_filter(cfg: &LogConfig) -> EnvFilter {
    cfg.level
        .as_deref()
        .and_then(|l| EnvFilter::try_new(l).ok())
        .or_else(|| EnvFilter::try_from_default_env().ok())
        .unwrap_or_else(|| EnvFilter::new("info"))
}

/// Install the global subscriber. Safe to call more than once per process (later calls keep the
/// first subscriber and return a handle whose ring stays empty and whose `set_level` errors).
#[must_use]
pub fn init(paths: &Paths, cfg: &LogConfig, foreground: bool) -> LogHandle {
    let shared = Shared::new(RING_CAPACITY);
    let (filter, reload_handle) = reload::Layer::new(initial_filter(cfg));

    let mut layers: Vec<Box<dyn Layer<Base> + Send + Sync>> = Vec::new();
    layers.push(Box::new(RingLayer(shared.clone())));

    let console = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    layers.push(match (cfg.json, foreground) {
        (true, _) => Box::new(console.json()),
        (false, true) => Box::new(console.pretty()),
        (false, false) => Box::new(console.compact()),
    });

    let mut guard = None;
    if std::fs::create_dir_all(&paths.logs).is_ok() {
        match tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("ferroskyd")
            .filename_suffix("log")
            .max_log_files(crate::activity::KEEP_DAYS)
            .build(&paths.logs)
        {
            Ok(appender) => {
                let (nb, g) = tracing_appender::non_blocking(appender);
                guard = Some(Arc::new(g));
                layers.push(Box::new(
                    tracing_subscriber::fmt::layer()
                        .with_ansi(false)
                        .with_writer(nb),
                ));
            }
            Err(e) => eprintln!("ferroskyd: file logging disabled: {e}"),
        }
    }

    #[cfg(target_os = "linux")]
    if !foreground
        && std::env::var_os("JOURNAL_STREAM").is_some()
        && let Ok(j) = tracing_journald::layer()
    {
        layers.push(Box::new(j));
    }

    let installed = tracing_subscriber::registry()
        .with(filter)
        .with(layers)
        .try_init()
        .is_ok();
    LogHandle {
        shared,
        reload: installed.then_some(reload_handle),
        fixed: is_fixed(cfg),
        _guard: guard,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_profile_sets_the_level_only_when_the_operator_did_not() {
        assert_eq!(profile_filter("warn"), "warn");
        let filter = profile_filter("debug");
        let subscriber = Registry::default().with(EnvFilter::new(&filter));
        tracing::subscriber::with_default(subscriber, || {
            assert!(tracing::enabled!(target: "ferrosky_app::core", Level::DEBUG));
            assert!(!tracing::enabled!(target: "hyper::proto", Level::DEBUG));
            assert!(tracing::enabled!(target: "hyper::proto", Level::INFO));
        });
        assert!(is_fixed(&LogConfig {
            level: Some("debug".into()),
            json: false,
        }));
    }

    fn handle_with(entries: &[(Level, &str)]) -> LogHandle {
        let shared = Shared::new(RING_CAPACITY);
        for (l, m) in entries {
            shared.push(*l, "t", (*m).to_owned(), serde_json::Map::new());
        }
        LogHandle {
            shared,
            reload: None,
            fixed: false,
            _guard: None,
        }
    }

    #[test]
    fn min_level_filter_newest_first() {
        let h = handle_with(&[
            (Level::DEBUG, "d"),
            (Level::INFO, "i"),
            (Level::ERROR, "e"),
            (Level::WARN, "w"),
        ]);
        let (v, next) = h.entries(Level::WARN, None, 10);
        let msgs: Vec<_> = v.iter().map(|r| r.message.as_str()).collect();
        assert_eq!(msgs, ["w", "e"]);
        assert!(next.is_none());
        let (v, _) = h.entries(Level::TRACE, None, 10);
        assert_eq!(v.len(), 4);
        assert_eq!(v[0].message, "w");
    }

    #[test]
    fn cursor_pages_without_overlap() {
        let entries: Vec<(Level, String)> =
            (0..10).map(|i| (Level::INFO, format!("m{i}"))).collect();
        let refs: Vec<(Level, &str)> = entries.iter().map(|(l, m)| (*l, m.as_str())).collect();
        let h = handle_with(&refs);
        let (p1, c1) = h.entries(Level::INFO, None, 4);
        assert_eq!(p1[0].message, "m9");
        let (p2, c2) = h.entries(Level::INFO, c1, 4);
        assert_eq!(p2[0].message, "m5");
        let (p3, c3) = h.entries(Level::INFO, c2, 4);
        assert_eq!(p3.len(), 2);
        assert!(c3.is_none());
        // Exact fit has no phantom next page.
        let (p, c) = h.entries(Level::INFO, None, 10);
        assert_eq!(p.len(), 10);
        assert!(c.is_none());
    }

    #[test]
    fn ring_is_bounded() {
        let shared = Shared::new(3);
        for i in 0..5 {
            shared.push(Level::INFO, "t", i.to_string(), serde_json::Map::new());
        }
        let h = LogHandle {
            shared,
            reload: None,
            fixed: false,
            _guard: None,
        };
        let (v, _) = h.entries(Level::INFO, None, 10);
        let msgs: Vec<_> = v.iter().map(|r| r.message.as_str()).collect();
        assert_eq!(msgs, ["4", "3", "2"]);
    }

    #[test]
    fn layer_captures_events_with_fields() {
        let shared = Shared::new(10);
        let sub = tracing_subscriber::registry().with(RingLayer(shared.clone()));
        let mut rx = shared.tx.subscribe();
        tracing::subscriber::with_default(sub, || {
            tracing::warn!(device = "cam", n = 3u64, "hello {}", 1);
        });
        let h = LogHandle {
            shared,
            reload: None,
            fixed: false,
            _guard: None,
        };
        let (v, _) = h.entries(Level::INFO, None, 5);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].message, "hello 1");
        assert_eq!(v[0].level, Level::WARN);
        assert_eq!(v[0].fields["device"], "cam");
        assert_eq!(v[0].fields["n"], 3);
        assert_eq!(rx.try_recv().unwrap().seq, 1);
        assert!(h.set_level("debug").is_err());
    }
}
