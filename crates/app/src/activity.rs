// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Activity log: what the daemon did, one line per step, in `<logs>/activity.<date>.log`.
//!
//! The daemon log follows the log level and mostly holds problems. This file always holds the
//! course of the night: requests that change something, jobs with their outcome, devices, frames,
//! guiding states and sequence steps. A tester can send it hours after a problem, also when the
//! daemon was restarted in between. The diagnostics bundle includes and masks it.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_equipment::EquipmentEvent;
use ferrosky_guiding::GuiderNotification;
use ferrosky_imaging::ImagingEvent;
use ferrosky_sequencer::{Node, SequenceDoc};
use parking_lot::Mutex;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;
use tracing_appender::non_blocking::{NonBlocking, WorkerGuard};
use uuid::Uuid;

use crate::events::Event;
use crate::guider::GuiderEvent;
use crate::jobs::{JobEvent, JobOutcome, JobSnapshot};
use crate::plugins::PluginEvent;
use crate::polar::PolarEvent;
use crate::scheduler::SchedulerEvent;

/// Days of files kept, the longest time a diagnostics bundle can ask for.
pub const KEEP_DAYS: usize = 14;
/// The sequence that was started last, below the data directory.
pub const LAST_SEQUENCE: &str = "sequence-last.json";
/// Longest line.
const MAX_CHARS: usize = 1000;
/// A sequence that repeats empty steps must not fill the disk.
const MAX_LINES_PER_MINUTE: u32 = 600;
/// How often the load of the computer is noted.
const HOST_EVERY: Duration = Duration::from_mins(10);

/// Writes the activity log. Cloning shares the file.
#[derive(Clone)]
pub struct Activity(Arc<Inner>);

struct Inner {
    out: Mutex<Out>,
    /// What the ids of the running sequence stand for.
    nodes: Mutex<HashMap<Uuid, String>>,
    last_sequence: PathBuf,
    _guard: Option<WorkerGuard>,
}

struct Out {
    file: Option<NonBlocking>,
    last: String,
    repeated: u32,
    minute: Instant,
    lines: u32,
    dropped: u32,
}

impl Activity {
    /// Open today's file. Without a writable directory nothing is logged.
    #[must_use]
    pub fn open(logs: &Path, data: &Path) -> Self {
        let appender = std::fs::create_dir_all(logs).ok().and_then(|()| {
            tracing_appender::rolling::Builder::new()
                .rotation(tracing_appender::rolling::Rotation::DAILY)
                .filename_prefix("activity")
                .filename_suffix("log")
                .max_log_files(KEEP_DAYS)
                .build(logs)
                .map_err(|error| tracing::warn!(%error, "the activity log is off"))
                .ok()
        });
        let (file, guard) = appender.map(tracing_appender::non_blocking).unzip();
        Self(Arc::new(Inner {
            out: Mutex::new(Out {
                file,
                last: String::new(),
                repeated: 0,
                minute: Instant::now(),
                lines: 0,
                dropped: 0,
            }),
            nodes: Mutex::default(),
            last_sequence: data.join(LAST_SEQUENCE),
            _guard: guard,
        }))
    }

    /// Add one line: what it is about (`job`, `device`, ...) and what happened.
    pub fn note(&self, topic: &str, text: &str) {
        self.0.out.lock().add(topic, text);
    }

    /// Kind and name of an item of the sequence that was started last.
    #[must_use]
    pub fn step(&self, id: Uuid) -> Option<String> {
        self.0.nodes.lock().get(&id).cloned()
    }

    /// Remember the items of a sequence that starts and keep a copy of it for the diagnostics.
    pub fn sequence_started(&self, document: &Arc<SequenceDoc>) {
        let mut names = HashMap::new();
        name_nodes(&document.root, &mut names);
        *self.0.nodes.lock() = names;
        let (inner, document) = (self.0.clone(), document.clone());
        tokio::task::spawn_blocking(move || {
            let written = serde_json::to_vec(&*document)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| Ok(crate::paths::atomic_write(&inner.last_sequence, &bytes)?));
            if let Err(error) = written {
                tracing::warn!(%error, "could not keep a copy of the started sequence");
            }
        });
    }

    /// Follow the events of the daemon until `shutdown`.
    pub(crate) fn follow(
        &self,
        mut events: ferrosky_core::bus::Subscription<Event>,
        host: impl Fn() -> ferrosky_proto::platform::SystemMetricsDto + Send + Sync + 'static,
        shutdown: CancellationToken,
    ) {
        let activity = self.clone();
        activity.note(
            "daemon",
            &format!(
                "started: Ferrosky {} on {} {}",
                env!("CARGO_PKG_VERSION"),
                sysinfo::System::long_os_version().unwrap_or_else(|_| std::env::consts::OS.into()),
                std::env::consts::ARCH
            ),
        );
        let host = Arc::new(host);
        tokio::spawn(async move {
            let mut load = tokio::time::interval(HOST_EVERY);
            load.tick().await;
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => {
                        activity.note("daemon", "stopping");
                        break;
                    }
                    _ = load.tick() => {
                        // Looks at the folder for pictures.
                        let host = host.clone();
                        if let Ok(load) = tokio::task::spawn_blocking(move || host()).await {
                            activity.note("host", &host_text(&load));
                        }
                    }
                    event = events.recv() => match event {
                        Ok(event) => {
                            let line = describe(&event.event, &activity.0.nodes.lock());
                            if let Some((topic, text)) = line {
                                activity.note(topic, &text);
                            }
                        }
                        Err(RecvError::Lagged(missed)) => {
                            activity.note("daemon", &format!("{missed} events missed"));
                        }
                        Err(RecvError::Closed) => break,
                    },
                }
            }
        });
    }
}

impl Out {
    fn add(&mut self, topic: &str, text: &str) {
        if self.file.is_none() {
            return;
        }
        let line = format!("{topic:<9} {}", one_line(text));
        if line == self.last {
            self.repeated += 1;
            return;
        }
        if self.minute.elapsed() >= Duration::from_mins(1) {
            self.minute = Instant::now();
            self.lines = 0;
            let dropped = std::mem::take(&mut self.dropped);
            if dropped > 0 {
                self.write(&format!("log       {dropped} lines left out"));
            }
        }
        if self.lines >= MAX_LINES_PER_MINUTE {
            self.dropped += 1;
            return;
        }
        self.lines += 1;
        let repeated = std::mem::take(&mut self.repeated);
        if repeated > 0 {
            self.write(&format!("log       the last line {repeated} more times"));
        }
        self.write(&line);
        self.last = line;
    }

    fn write(&mut self, line: &str) {
        if let Some(file) = &mut self.file {
            let at = jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%S%.3fZ");
            let _ = file.write_all(format!("{at} {line}\n").as_bytes());
        }
    }
}

fn one_line(text: &str) -> String {
    let mut line: String = text
        .chars()
        .take(MAX_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if text.chars().nth(MAX_CHARS).is_some() {
        line.push_str("...");
    }
    line
}

fn name_nodes(node: &Node, names: &mut HashMap<Uuid, String>) {
    let name = node
        .params
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
        .map_or_else(
            || node.kind.clone(),
            |name| format!("{} \"{name}\"", node.kind),
        );
    names.insert(node.id, name);
    for child in node
        .items
        .iter()
        .chain(&node.conditions)
        .chain(&node.triggers)
    {
        name_nodes(child, names);
    }
}

fn host_text(load: &ferrosky_proto::platform::SystemMetricsDto) -> String {
    let mib = |bytes: Option<u64>| {
        bytes.map_or_else(|| "?".into(), |b| format!("{} MiB", b / (1024 * 1024)))
    };
    let percent = |value: Option<f32>| value.map_or_else(|| "?".into(), |v| format!("{v:.0} %"));
    let mut text = format!(
        "cpu {} (Ferrosky {}), memory free {} (Ferrosky {}), images free {}",
        percent(load.host_cpu_percent),
        percent(load.process_cpu_percent),
        mib(load.host_available_memory_bytes),
        mib(load.process_resident_memory_bytes),
        mib(load.images.as_ref().map(|images| images.available_bytes)),
    );
    let hottest = load
        .hardware
        .iter()
        .flat_map(|hardware| hardware.temperatures.iter().flatten())
        .map(|sensor| sensor.temperature_c)
        .fold(None, |high: Option<f32>, t| {
            Some(high.map_or(t, |h| h.max(t)))
        });
    if let Some(hottest) = hottest {
        let _ = write!(text, ", hottest sensor {hottest:.0} °C");
    }
    text
}

/// The line for an event. State triggers, progress and per-frame telemetry have none: they
/// repeat all the time, and guide steps are in the guide log.
fn describe(event: &Event, nodes: &HashMap<Uuid, String>) -> Option<(&'static str, String)> {
    Some(match event {
        Event::Equipment(event) => match event {
            EquipmentEvent::StateChanged { .. }
            | EquipmentEvent::AuxiliaryStateChanged { .. }
            | EquipmentEvent::AvailableChanged { .. } => return None,
            event => ("device", format!("{event:?}")),
        },
        Event::Imaging(event) => ("image", image(event)?),
        Event::Guider(event) => match &**event {
            GuiderEvent::Frame { .. } => return None,
            GuiderEvent::Notification(event) => match event {
                GuiderNotification::Step(_)
                | GuiderNotification::SettleProgress(_)
                | GuiderNotification::FrameAvailable { .. }
                | GuiderNotification::CalibrationStep { .. }
                | GuiderNotification::Coach(_) => return None,
                event => ("guider", format!("{event:?}")),
            },
        },
        Event::Polar(event) => match &**event {
            PolarEvent::Progress { .. } | PolarEvent::Frame { .. } => return None,
            event => ("polar", format!("{event:?}")),
        },
        Event::SequenceState(status) => ("sequence", format!("run {status:?}")),
        Event::SequenceNode { id, state } => {
            let name = nodes.get(id).map_or("item", String::as_str);
            let mut text = format!(
                "{name} {:?}, attempt {} [{id}]",
                state.status, state.attempt
            );
            for more in [&state.error, &state.detail].into_iter().flatten() {
                text.push_str(": ");
                text.push_str(more);
            }
            ("sequence", text)
        }
        Event::SequenceWarning(warning) => ("sequence", format!("warning: {}", warning.message)),
        Event::AutofocusPoint(point) => ("focus", format!("{point:?}")),
        Event::AutofocusFit(fit) => ("focus", format!("{fit:?}")),
        Event::FlatFrame(frame) => ("flats", format!("{frame:?}")),
        Event::Job(event) => ("job", job(event)?),
        Event::Prompt(event) => ("prompt", format!("{event:?}")),
        Event::Profile(event) => ("profile", format!("{event:?}")),
        Event::UsbInventoryChanged => ("usb", "devices changed".into()),
        Event::DeviceNamesChanged => ("device", "names changed".into()),
        Event::PlateSolve {
            job_id,
            result: Some(result),
            ..
        } => match &**result {
            Ok(solution) => ("solve", format!("{solution:?} [{job_id}]")),
            Err(error) => ("solve", format!("failed: {error} [{job_id}]")),
        },
        Event::Coord(event) => ("group", format!("{event:?}")),
        Event::Scheduler(event) => match &**event {
            SchedulerEvent::Progress(_) => return None,
            event => ("scheduler", format!("{event:?}")),
        },
        Event::Notification(event) => ("message", format!("{event:?}")),
        Event::Livestack(event) => ("livestack", format!("{event:?}")),
        Event::Plugin(event) => match &**event {
            PluginEvent::State(state) => ("plugin", format!("{state:?}")),
            PluginEvent::Log(_) | PluginEvent::Custom { .. } => return None,
        },
        Event::PlateSolve { .. }
        | Event::PolarAdjuster
        | Event::PolarController
        | Event::SequenceChanged { .. }
        | Event::DeviceState(_)
        | Event::UpdateChanged
        | Event::ImagingState
        | Event::PlateSolversChanged
        | Event::Log(_)
        | Event::Gnss(_) => return None,
    })
}

fn image(event: &ImagingEvent) -> Option<String> {
    Some(match event {
        ImagingEvent::LiveViewFrame(_) => return None,
        ImagingEvent::Captured(image) => format!(
            "captured {:?} {} s, filter {}, target {}, gain {}, {}x{} bin {}, sensor {}, {} [{}]",
            image.image_type,
            image.exposure.as_secs_f64(),
            image.filter.as_deref().unwrap_or("-"),
            image.target_name.as_deref().unwrap_or("-"),
            image.gain.map_or_else(|| "-".into(), |g| g.to_string()),
            image.width,
            image.height,
            image.binning,
            image
                .sensor_temperature_c
                .map_or_else(|| "-".into(), |t| format!("{t:.1} °C")),
            image.camera_name,
            image.id,
        ),
        ImagingEvent::Saved(image) => format!(
            "saved {} [{}]",
            image
                .file
                .as_ref()
                .map_or_else(|| "without a file".into(), |f| f.path.display().to_string()),
            image.id
        ),
        ImagingEvent::SaveFailed { id, error } => format!("saving failed: {error} [{id}]"),
        ImagingEvent::Deleted { id } => format!("left the list [{id}]"),
    })
}

fn job(event: &JobEvent) -> Option<String> {
    Some(match event {
        JobEvent::Progress { .. } => return None,
        JobEvent::Created(job) => format!("{} started [{}]", job.kind, job.id),
        JobEvent::Finished(job) => {
            let outcome = match &job.outcome {
                Some(JobOutcome::Succeeded(result)) if result.is_null() => "done".into(),
                Some(JobOutcome::Succeeded(result)) => format!("done: {result}"),
                Some(JobOutcome::Failed {
                    kind,
                    message,
                    extra,
                }) => {
                    let reason = extra
                        .get("reason")
                        .map_or_else(String::new, |reason| format!(", {reason}"));
                    format!("FAILED ({kind:?}{reason}): {message}")
                }
                Some(JobOutcome::Cancelled) => "cancelled".into(),
                None => "ended".into(),
            };
            format!("{}{} {outcome} [{}]", job.kind, took(job), job.id)
        }
    })
}

fn took(job: &JobSnapshot) -> String {
    match (&job.started_at, &job.finished_at) {
        (Some(from), Some(to)) => {
            format!(" after {:.1} s", to.duration_since(*from).as_secs_f64())
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(dir: &Path) -> String {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("activity."))
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect()
    }

    #[test]
    fn repeats_are_counted_and_a_flood_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let activity = Activity::open(dir.path(), dir.path());
        for _ in 0..5 {
            activity.note("request", "POST /mount/jog 200");
        }
        activity.note("job", "two\nlines");
        for n in 0..2 * MAX_LINES_PER_MINUTE {
            activity.note("sequence", &n.to_string());
        }
        // Dropping the last handle flushes the file.
        drop(activity);
        let text = text(dir.path());
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].ends_with("request   POST /mount/jog 200"));
        assert!(lines[1].ends_with("the last line 4 more times"));
        assert!(lines[2].ends_with("job       two lines"));
        assert_eq!(lines.len(), MAX_LINES_PER_MINUTE as usize + 1);
    }

    #[test]
    fn events_have_a_readable_line_and_telemetry_has_none() {
        let id = Uuid::now_v7();
        let nodes = HashMap::from([(id, "focus.autofocus \"M 31\"".to_owned())]);
        let mut state = ferrosky_sequencer::runtime::NodeState::new(
            ferrosky_sequencer::runtime::NodeStatus::Failed,
            2,
        );
        state.error = Some("no stars".into());
        let (topic, line) = describe(&Event::SequenceNode { id, state }, &nodes).unwrap();
        assert_eq!(topic, "sequence");
        assert!(line.starts_with("focus.autofocus \"M 31\" Failed, attempt 2"));
        assert!(line.ends_with(": no stars"));
        assert!(describe(&Event::ImagingState, &nodes).is_none());
        assert!(
            describe(
                &Event::SequenceState(ferrosky_sequencer::runtime::RunStatus::Running),
                &nodes
            )
            .is_some()
        );
    }

    #[test]
    fn long_text_stays_on_one_line() {
        let line = one_line(&"ä\n".repeat(MAX_CHARS));
        assert_eq!(line.chars().count(), MAX_CHARS + 3);
        assert!(!line.contains('\n'));
    }
}
