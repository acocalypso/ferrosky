// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Diagnostics bundle (T80): one zip with everything needed to analyse a reported problem.
//!
//! Layout (all text, secrets redacted, see [`redact`]):
//!
//! | Path | Content |
//! |---|---|
//! | `summary.json` | version, build, OS, CPU, RAM, disk, uptime, instance, ports, time |
//! | `config.toml` | effective daemon configuration (re-serialized, secrets redacted) |
//! | `profiles/active.json`, `profiles/list.json` | active profile (site rounded, names masked), profile list |
//! | `equipment.json` | slots, selection, connection, properties, discovery, USB, serial ports, claims |
//! | `state.json` | guider status/settings/algorithms/coach, imaging state, recent jobs and events |
//! | `updates.json` | installed version, channel and the outcome of the last update |
//! | `sequence.json` | the sequence that was started last |
//! | `reports/` | session reports of the last `days` days |
//! | `logs/` | daemon and activity logs of the last `days` days (capped), the in-memory log ring |
//! | `guide-logs/` | the internal guider's guide logs of the last `days` days (optional) |
//! | `incidents/` | incident list, optionally the archives of the three newest incidents |
//! | `crash/` | panic reports ([`panic`]), within the log size cap |
//! | `README.txt` | contents and redaction rules |
//!
//! [`prepare`] gathers the live state (async) and lists the files (on a blocking thread);
//! [`Bundle::preview`] lists them with sizes; [`Bundle::write`] streams the zip into a writer
//! on a blocking thread. [`prepare_preview`] skips the device property reads.
//!
//! Memory stays bounded for the Raspberry Pi: one bundle is built per data directory at a time
//! ([`Busy`] otherwise), log files are masked in chunks of whole lines, and incident archives
//! are fetched one at a time while the zip is written, each capped at
//! [`MAX_INCIDENT_ARCHIVE_BYTES`].

pub mod panic;
pub mod redact;

pub use panic::{crash_dir, install_panic_hook};
pub use redact::Masker;

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Read as _, Seek as _, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::Context as _;
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::{
    DiagnosticsFileDto, DiagnosticsOptions, DiagnosticsPreviewDto, GuideLogSourceDto,
};
use serde::Serialize;
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::CoreHandle;

const MIB: u64 = 1024 * 1024;
/// Default days of logs.
pub const DEFAULT_DAYS: u32 = 3;
/// Most days of logs.
pub const MAX_DAYS: u32 = 14;
/// Most bytes that a log may grow between listing and writing the bundle.
const MAX_LOG_GROWTH_BYTES: u64 = MIB;
/// Largest part of one log file taken (its newest bytes).
pub const MAX_LOG_FILE_BYTES: u64 = 20 * MIB;
/// Most bytes of daemon logs and crash reports in a bundle.
pub const MAX_LOG_TOTAL_BYTES: u64 = 50 * MIB;
/// Most bytes of guide logs in a bundle.
pub const MAX_GUIDE_LOG_TOTAL_BYTES: u64 = 50 * MIB;
/// Incident archives included with `includeIncidents`.
pub const MAX_INCIDENT_ARCHIVES: usize = 3;
/// Largest incident archive taken (held in memory while it is masked).
pub const MAX_INCIDENT_ARCHIVE_BYTES: usize = 32 * 1024 * 1024;
/// Text is masked in chunks of whole lines of about this size.
const MASK_CHUNK_BYTES: usize = 256 * 1024;
/// Longest line read at once; longer lines are split.
const MAX_LINE_BYTES: u64 = 1024 * 1024;
/// Largest JSON file of an incident archive parsed as a whole (larger ones are masked as text).
const MAX_PARSED_JSON_BYTES: u64 = 4 * MIB;
/// Extensions of the incident archive entries that are masked; others are copied unchanged.
const TEXT_EXTENSIONS: [&str; 6] = ["txt", "log", "json", "csv", "toml", "md"];
/// Most recent events in `state.json`.
pub const MAX_EVENTS: usize = 500;
/// Most recent jobs in `state.json`.
pub const MAX_JOBS: usize = 50;
/// Most session reports in a bundle.
const MAX_REPORTS: usize = 10;
/// Most recent guide steps in `state.json`.
const MAX_GUIDE_STEPS: usize = 200;
/// Longest event or state description.
const DETAIL_CHARS: usize = 2000;
/// Time allowed for reading the properties of one connected device.
const PROPERTY_TIMEOUT: Duration = Duration::from_secs(3);

/// Effective bundle options (defaults and limits applied).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches mirroring the wire options"
)]
pub struct BundleOptions {
    /// Days of logs (1..=[`MAX_DAYS`]).
    pub days: u32,
    /// Include the internal guide logs.
    pub include_guide_logs: bool,
    /// Include the archives of the newest incidents.
    pub include_incidents: bool,
    /// Keep the site location unmasked.
    pub include_location: bool,
    /// Keep the observer and observatory names unmasked.
    pub include_site_names: bool,
}

impl Default for BundleOptions {
    fn default() -> Self {
        Self {
            days: DEFAULT_DAYS,
            include_guide_logs: true,
            include_incidents: false,
            include_location: false,
            include_site_names: false,
        }
    }
}

impl BundleOptions {
    /// Options from the wire, with defaults and the day limit applied.
    #[must_use]
    pub fn from_dto(dto: &DiagnosticsOptions) -> Self {
        let d = Self::default();
        Self {
            days: dto.days.unwrap_or(d.days).clamp(1, MAX_DAYS),
            include_guide_logs: dto.include_guide_logs.unwrap_or(d.include_guide_logs),
            include_incidents: dto.include_incidents.unwrap_or(d.include_incidents),
            include_location: dto.include_location.unwrap_or(d.include_location),
            include_site_names: dto.include_site_names.unwrap_or(d.include_site_names),
        }
    }

    /// The options on the wire (every field set).
    #[must_use]
    pub fn to_dto(self) -> DiagnosticsOptions {
        DiagnosticsOptions {
            days: Some(self.days),
            include_guide_logs: Some(self.include_guide_logs),
            include_incidents: Some(self.include_incidents),
            include_location: Some(self.include_location),
            include_site_names: Some(self.include_site_names),
        }
    }
}

/// Content of one bundle file.
enum Content {
    /// Final (already masked) text.
    Text(String),
    /// The newest `len` bytes of a text file, masked while writing.
    /// `listed` is its size when the bundle was put together: a log that grew since is not cut.
    File {
        path: PathBuf,
        len: u64,
        listed: u64,
    },
    /// An incident archive, fetched by [`Bundle::write`] when it is written; its text entries
    /// are masked.
    Incident { id: String, estimate: u64 },
}

struct Entry {
    name: String,
    content: Content,
}

impl Entry {
    fn text(name: impl Into<String>, text: String) -> Self {
        Self {
            name: name.into(),
            content: Content::Text(text),
        }
    }

    /// Uncompressed size and whether it is an estimate.
    fn size(&self) -> (u64, bool) {
        match &self.content {
            Content::Text(t) => (t.len() as u64, false),
            Content::File { len, .. } => (*len, false),
            Content::Incident { estimate, .. } => (*estimate, true),
        }
    }
}

/// A prepared diagnostics bundle: the file list with the generated documents.
pub struct Bundle {
    file_name: String,
    options: BundleOptions,
    masker: Masker,
    entries: Vec<Entry>,
    /// Held from [`prepare`] until the zip is written.
    guard: Option<BuildGuard>,
}

/// Another diagnostics bundle of the same daemon is being created.
#[derive(Debug, thiserror::Error)]
#[error("another diagnostics bundle is being created; try again when it is finished")]
pub struct Busy;

/// Data directories with a bundle in progress.
static BUILDING: LazyLock<parking_lot::Mutex<HashSet<PathBuf>>> =
    LazyLock::new(|| parking_lot::Mutex::new(HashSet::new()));

/// Marks a bundle of one data directory (daemon) in progress; released on drop.
#[derive(Debug)]
pub struct BuildGuard(PathBuf);

impl BuildGuard {
    /// Reserve the bundle builder of the daemon whose data directory is `data`; `None` when a
    /// bundle is already in progress.
    #[must_use]
    pub fn try_acquire(data: &Path) -> Option<Self> {
        BUILDING
            .lock()
            .insert(data.to_path_buf())
            .then(|| Self(data.to_path_buf()))
    }
}

impl Drop for BuildGuard {
    fn drop(&mut self) {
        BUILDING.lock().remove(&self.0);
    }
}

impl std::fmt::Debug for Bundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bundle")
            .field("file_name", &self.file_name)
            .field("options", &self.options)
            .field("files", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Bundle {
    /// `ferrosky-diagnostics-<instance>-<yyyyMMdd-HHmmss>.zip` (UTC).
    #[must_use]
    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// The files with their uncompressed sizes.
    #[must_use]
    pub fn preview(&self) -> DiagnosticsPreviewDto {
        let files: Vec<DiagnosticsFileDto> = self
            .entries
            .iter()
            .map(|e| {
                let (size_bytes, estimated) = e.size();
                DiagnosticsFileDto {
                    path: e.name.clone(),
                    size_bytes,
                    estimated,
                }
            })
            .collect();
        DiagnosticsPreviewDto {
            file_name: self.file_name.clone(),
            total_bytes: files.iter().map(|f| f.size_bytes).sum(),
            files,
            options: self.options.to_dto(),
            redactions: redact::rules(
                self.options.include_location,
                self.options.include_site_names,
            ),
        }
    }

    /// Write the zip into `out` on a blocking thread, fetching the incident archives one at a
    /// time while writing.
    ///
    /// # Errors
    /// Writing failed (for example the client went away).
    pub async fn write(self, core: &CoreHandle, out: Box<dyn Write + Send>) -> anyhow::Result<()> {
        let runtime = tokio::runtime::Handle::current();
        let core = core.clone();
        tokio::task::spawn_blocking(move || {
            let Self {
                masker,
                entries,
                guard,
                ..
            } = self;
            // a blocking thread may wait for the runtime
            let mut fetch = |id: &str| runtime.block_on(incident_archive(&core, id));
            let result = write_zip(entries, &masker, out, &mut fetch);
            drop(guard);
            result
        })
        .await
        .context("diagnostics writer stopped")?
    }
}

/// Collects an incident archive in memory (bounded).
#[derive(Clone, Default)]
struct SharedBuf(Arc<parking_lot::Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut buf = self.0.lock();
        if buf.len() + data.len() > MAX_INCIDENT_ARCHIVE_BYTES {
            return Err(std::io::Error::other("incident archive too large"));
        }
        buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn incident_archive(core: &CoreHandle, id: &str) -> anyhow::Result<Vec<u8>> {
    let buf = SharedBuf::default();
    core.guider()
        .write_incident_archive(id, Box::new(buf.clone()))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let bytes = std::mem::take(&mut *buf.0.lock());
    Ok(bytes)
}

/// Gather the state and list the files of a bundle to download. One bundle per daemon is
/// prepared and written at a time.
///
/// # Errors
/// [`Busy`] while another bundle of this daemon is in progress; the blocking collector stopped
/// unexpectedly.
pub async fn prepare(core: &CoreHandle, options: BundleOptions) -> anyhow::Result<Bundle> {
    let guard = BuildGuard::try_acquire(&core.paths().data).ok_or(Busy)?;
    let mut bundle = collect(core, options, true).await?;
    bundle.guard = Some(guard);
    Ok(bundle)
}

/// Gather the state and list the files of a bundle for its preview: like [`prepare`], without
/// reading device properties and without waiting for a bundle in progress.
///
/// # Errors
/// The blocking collector stopped unexpectedly.
pub async fn prepare_preview(core: &CoreHandle, options: BundleOptions) -> anyhow::Result<Bundle> {
    collect(core, options, false).await
}

async fn collect(
    core: &CoreHandle,
    options: BundleOptions,
    properties: bool,
) -> anyhow::Result<Bundle> {
    let live = Live::gather(core, properties).await;
    let core = core.clone();
    tokio::task::spawn_blocking(move || build(&core, options, live))
        .await
        .context("diagnostics collector stopped")
}

/// Write a bundle into `out` (prepare + write).
///
/// # Errors
/// See [`prepare`] and [`Bundle::write`].
pub async fn write_bundle(
    core: &CoreHandle,
    options: BundleOptions,
    out: Box<dyn Write + Send>,
) -> anyhow::Result<()> {
    prepare(core, options).await?.write(core, out).await
}

// ---- live state (async) ---------------------------------------------------------------------

/// State that needs async calls.
struct Live {
    equipment: Value,
    incidents: Value,
    /// Newest first, with their size on disk.
    incident_ids: Vec<(String, u64)>,
    algorithms: Value,
    coach: Value,
}

impl Live {
    async fn gather(core: &CoreHandle, properties: bool) -> Self {
        let equipment = equipment_json(core, properties).await;
        let (incidents, incident_ids) = match core.guider().incidents().await {
            Ok(list) => {
                let ids = list
                    .incidents
                    .iter()
                    .map(|i| (i.id.clone(), u64::try_from(i.size_bytes).unwrap_or(0)))
                    .collect();
                (val(&list), ids)
            }
            Err(error) => (json!({ "error": error.to_string() }), Vec::new()),
        };
        let algorithms = core
            .guider()
            .algorithms()
            .map_or_else(|e| json!({ "error": e.to_string() }), |a| val(&a));
        let coach = core
            .guider()
            .coach_status()
            .map_or_else(|e| json!({ "error": e.to_string() }), |c| val(&c));
        Self {
            equipment,
            incidents,
            incident_ids,
            algorithms,
            coach,
        }
    }
}

async fn equipment_json(core: &CoreHandle, read_properties: bool) -> Value {
    let manager = core.equipment().clone();
    let slots = futures::future::join_all(DeviceKind::ALL.iter().map(|&kind| {
        let manager = manager.clone();
        async move {
            let available = manager
                .available_with_claims(kind)
                .await
                .map_or_else(|e| json!({ "error": e.to_string() }), |list| val(&list));
            let handle = manager.handle(kind);
            let open = handle.as_ref().map(|h| {
                json!({
                    "descriptor": val(h.descriptor()),
                    "connected": h.is_connected(),
                    "faulted": h.is_faulted(),
                    "alive": h.is_alive(),
                })
            });
            let connected = handle.filter(ferrosky_equipment::handle::AnyHandle::is_connected);
            let skipped = connected.is_some() && !read_properties;
            let properties = match connected.filter(|_| read_properties) {
                Some(h) => match tokio::time::timeout(PROPERTY_TIMEOUT, h.properties()).await {
                    Ok(Ok(p)) => val(&p),
                    Ok(Err(e)) => json!({ "error": e.to_string() }),
                    Err(_) => json!({ "error": "timed out" }),
                },
                None if skipped => json!("not read for the preview"),
                None => Value::Null,
            };
            json!({
                "kind": val(&kind),
                "slot": crate::slot_name(kind),
                "summary": val(&manager.summary(kind)),
                "selected": manager.selected(kind),
                "open": open,
                "properties": properties,
                "available": available,
            })
        }
    }))
    .await;
    json!({
        "slots": slots,
        "usb": val(&core.usb_devices()),
        "serialPorts": val(&core.platform().serial_ports()),
        "claimRuntimeDir": core.paths().claim_runtime.to_string_lossy(),
    })
}

// ---- file list (blocking) -------------------------------------------------------------------

fn build(core: &CoreHandle, options: BundleOptions, live: Live) -> Bundle {
    let now = jiff::Timestamp::now();
    let profile = core.profiles().active();
    let site = &profile.settings.site;
    let mut masker = Masker::new(std::env::home_dir().map(|h| h.to_string_lossy().into_owned()));
    if !options.include_location {
        masker = masker.with_location(site.latitude_deg, site.longitude_deg);
    }
    if !options.include_site_names {
        masker = masker.with_site_names(&site.observer, &site.observatory);
    }
    let file_name = format!(
        "ferrosky-diagnostics-{}-{}.zip",
        safe_name(&core.instance().name),
        now.strftime("%Y%m%d-%H%M%S")
    );
    let keep = options.include_location;
    let cutoff = now
        .checked_sub(jiff::SignedDuration::from_hours(
            24 * i64::from(options.days),
        ))
        .unwrap_or(now);

    let mut entries = vec![
        Entry::text(
            "summary.json",
            masker.json(summary_json(core, options, now), true),
        ),
        Entry::text("config.toml", config_toml(core, &masker)),
        Entry::text(
            "profiles/active.json",
            masker.json(profile_json(core, &profile), keep),
        ),
        Entry::text(
            "profiles/list.json",
            masker.json(val(&core.profiles().list()), keep),
        ),
        Entry::text("equipment.json", masker.json(live.equipment, keep)),
        Entry::text(
            "updates.json",
            masker.json(val(&core.updates().describe()), keep),
        ),
        Entry::text(
            "state.json",
            masker.json(state_json(core, &live.algorithms, &live.coach), keep),
        ),
    ];
    if let Some(document) = read_json(&core.paths().data.join(crate::activity::LAST_SEQUENCE)) {
        entries.push(Entry::text("sequence.json", masker.json(document, keep)));
    }
    let mut notes = Vec::new();
    entries.extend(report_entries(core, cutoff, &masker, keep, &mut notes));
    // crash reports first: they share the log budget and matter most
    let mut log_budget = MAX_LOG_TOTAL_BYTES;
    let crash = capped(
        panic::reports(&crash_dir(&core.paths().logs)).into_iter(),
        "crash",
        &mut log_budget,
        &mut notes,
    );
    entries.extend(log_entries(
        &core.paths().logs,
        cutoff,
        &mut log_budget,
        &mut notes,
    ));
    entries.push(Entry::text(
        "logs/ring-buffer.txt",
        masker.text(&log_ring(core)),
    ));
    if options.include_guide_logs {
        entries.extend(guide_log_entries(core, cutoff, &mut notes));
    }
    entries.push(Entry::text(
        "incidents/list.json",
        masker.json(live.incidents, keep),
    ));
    if options.include_incidents {
        entries.extend(
            live.incident_ids
                .into_iter()
                .take(MAX_INCIDENT_ARCHIVES)
                .map(|(id, estimate)| Entry {
                    name: format!("incidents/{}.zip", safe_name(&id)),
                    content: Content::Incident { id, estimate },
                }),
        );
    }
    entries.extend(crash);
    let mut names = HashSet::new();
    for entry in &mut entries {
        entry.name = unique_name(&mut names, &entry.name);
    }
    let readme = readme(core, options, now, &entries, &notes);
    entries.push(Entry::text(unique_name(&mut names, "README.txt"), readme));
    Bundle {
        file_name,
        options,
        masker,
        entries,
        guard: None,
    }
}

/// A JSON file of the daemon, unless it is missing, damaged or too large to parse.
fn read_json(path: &Path) -> Option<Value> {
    if fs::metadata(path).ok()?.len() > MAX_PARSED_JSON_BYTES {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// The newest session reports since `cutoff`.
fn report_entries(
    core: &CoreHandle,
    cutoff: jiff::Timestamp,
    masker: &Masker,
    keep_location: bool,
    notes: &mut Vec<String>,
) -> Vec<Entry> {
    let Ok(read) = fs::read_dir(core.paths().data.join("reports")) else {
        return Vec::new();
    };
    let mut files: Vec<(jiff::Timestamp, PathBuf)> = read
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| Some((modified(&p)?, p)))
        .filter(|(m, _)| *m >= cutoff)
        .collect();
    files.sort_by(|a, b| b.cmp(a));
    if files.len() > MAX_REPORTS {
        notes.push(format!(
            "{} older session reports omitted",
            files.len() - MAX_REPORTS
        ));
        files.truncate(MAX_REPORTS);
    }
    files
        .iter()
        .filter_map(|(_, path)| {
            let name = safe_name(&path.file_stem()?.to_string_lossy());
            let report = masker.json(read_json(path)?, keep_location);
            Some(Entry::text(format!("reports/{name}.json"), report))
        })
        .collect()
}

/// `name`, or `name` with `-2`, `-3`... before its extension when already taken.
fn unique_name(taken: &mut HashSet<String>, name: &str) -> String {
    if taken.insert(name.to_owned()) {
        return name.to_owned();
    }
    let file_start = name.rfind('/').map_or(0, |i| i + 1);
    let (stem, extension) = match name[file_start..].find('.') {
        Some(dot) if dot > 0 => name.split_at(file_start + dot),
        _ => (name, ""),
    };
    let mut n = 2_u64;
    loop {
        let candidate = format!("{stem}-{n}{extension}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

/// Letters, digits, `-` and `_` only.
fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn truncate(mut text: String) -> String {
    if text.len() > DETAIL_CHARS {
        let mut end = DETAIL_CHARS;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text
}

fn summary_json(core: &CoreHandle, options: BundleOptions, now: jiff::Timestamp) -> Value {
    let started = core.started_at();
    let zoned = jiff::ZonedDateTime::now();
    let memory = sysinfo::System::new().ok().map(|mut s| {
        s.refresh_memory();
        json!({ "totalBytes": s.total_memory(), "availableBytes": s.available_memory() })
    });
    json!({
        "product": "Ferrosky",
        "version": env!("CARGO_PKG_VERSION"),
        "apiVersion": ferrosky_proto::API_VERSION,
        "gitCommit": option_env!("FERROSKY_BUILD_COMMIT"),
        "buildDate": option_env!("FERROSKY_BUILD_DATE"),
        "buildProfile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "osVersion": sysinfo::System::long_os_version().ok(),
        "kernelVersion": sysinfo::System::kernel_version().ok(),
        "cpuCount": std::thread::available_parallelism().map_or(0, usize::from),
        "physicalCores": sysinfo::System::physical_core_count().ok(),
        "memory": memory,
        "process": val(&core.metrics()),
        "dataDir": core.paths().data.to_string_lossy(),
        "dataDisk": disk_of(&core.paths().data),
        "daemonStartedAt": started.to_string(),
        "daemonUptimeS": core.uptime_s(),
        "hostUptimeS": sysinfo::System::uptime().ok(),
        "instance": {
            "name": core.instance().name,
            "id": core.instance().id,
            "port": core.instance().port,
        },
        "ports": { "api": core.instance().port, "configuredApi": core.config().api.port },
        "simulator": core.sim_enabled(),
        "time": {
            "utc": now.to_string(),
            "local": zoned.to_string(),
            "timeZone": zoned.time_zone().iana_name(),
            "utcOffsetS": zoned.offset().seconds(),
        },
        "timeNote": "All times are the daemon host's system clock. Compare `time.utc` with the \
                     time the bundle was requested to spot a wrong host clock (no NTP sync, \
                     Raspberry Pi without RTC).",
        "options": val(&options.to_dto()),
    })
}

/// A serializable value as JSON (an error object when it cannot be serialized).
/// The profile with its secret settings replaced by `{"set": bool}` (the declared secrets; the
/// name-based rules of [`redact`] apply on top).
fn profile_json(core: &CoreHandle, profile: &ferrosky_profile::Profile) -> Value {
    let mut value = val(profile);
    if let Some(profile_value) = value.as_object_mut() {
        // Raw values; `settings.plugins` of the document has them without secrets.
        profile_value.remove("pluginSettings");
        profile_value.insert("settings".into(), core.settings_document(profile));
    }
    value
}

fn val<T: Serialize + ?Sized>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or_else(|e| json!({ "error": e.to_string() }))
}

fn disk_of(path: &Path) -> Value {
    let Ok(disks) = sysinfo::Disks::new_with_refreshed_list() else {
        return Value::Null;
    };
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    disks
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map_or(Value::Null, |d| {
            json!({
                "mountPoint": d.mount_point().to_string_lossy(),
                "totalBytes": d.total_space(),
                "availableBytes": d.available_space(),
            })
        })
}

fn config_toml(core: &CoreHandle, masker: &Masker) -> String {
    let header = "# Effective ferroskyd configuration (re-serialized; secrets redacted)\n";
    let text = match toml::Value::try_from(core.config()) {
        Ok(mut value) => {
            redact::redact_toml(&mut value);
            toml::to_string_pretty(&value).unwrap_or_else(|e| format!("# not serializable: {e}\n"))
        }
        Err(e) => format!("# not serializable as TOML: {e}\n"),
    };
    masker.mask_paths(&format!("{header}{text}"))
}

fn state_json(core: &CoreHandle, algorithms: &Value, coach: &Value) -> Value {
    let guider = core.guider();
    let mut jobs = core.jobs().list(None, None);
    jobs.sort_by_key(|j| std::cmp::Reverse(j.created_at));
    let jobs: Vec<Value> = jobs
        .iter()
        .take(MAX_JOBS)
        .map(|j| {
            json!({
                "id": j.id,
                "kind": j.kind,
                "state": format!("{:?}", j.state),
                "createdAt": j.created_at.to_string(),
                "startedAt": j.started_at.as_ref().map(ToString::to_string),
                "finishedAt": j.finished_at.as_ref().map(ToString::to_string),
                "resources": format!("{:?}", j.resources),
                "progress": truncate(format!("{:?}", j.progress)),
                "outcome": j.outcome.as_ref().map(|o| truncate(format!("{o:?}"))),
            })
        })
        .collect();
    let err = |e: &dyn std::fmt::Display| json!({ "error": e.to_string() });
    json!({
        "guider": {
            "source": val(&guider.source()),
            "status": val(&guider.status()),
            "calibration": guider.calibration().map_or_else(|e| err(&e), |c| val(&c)),
            "lastAlert": val(&guider.last_alert()),
            "lastStarLost": val(&guider.last_star_lost()),
            "settings": guider.settings().map_or_else(|e| err(&e), |s| val(&s)),
            "algorithms": algorithms,
            "coach": coach,
            "recentSteps": val(&guider.history(MAX_GUIDE_STEPS)),
        },
        "imaging": truncate(format!("{:?}", *core.imaging().state().borrow())),
        "jobs": jobs,
        "events": recent_events(core),
    })
}

fn recent_events(core: &CoreHandle) -> Vec<Value> {
    let journal = core.journal();
    let items = journal
        .after(0)
        .or_else(|(_, through)| journal.after(through))
        .unwrap_or_default();
    let mut events: Vec<Value> = items
        .iter()
        .rev()
        .filter(|(_, e)| !matches!(e.event, crate::Event::Log(_)))
        .take(MAX_EVENTS)
        .map(|(seq, e)| {
            json!({
                "seq": seq,
                "at": e.at.to_string(),
                "event": truncate(format!("{:?}", e.event)),
            })
        })
        .collect();
    events.reverse();
    events
}

fn log_ring(core: &CoreHandle) -> String {
    let (mut records, _) =
        core.log()
            .entries(tracing::Level::TRACE, None, crate::logging::RING_CAPACITY);
    records.reverse();
    let mut out = String::new();
    for r in records {
        let _ = write!(out, "{} {:>5} {}: {}", r.at.0, r.level, r.target, r.message);
        if !r.fields.is_empty() {
            out.push(' ');
            out.push_str(&Value::Object(r.fields).to_string());
        }
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str("(the in-memory log ring is empty)\n");
    }
    out
}

/// A text file entry (`<dir>/<file name>`), capped to its newest `cap` bytes.
fn file_entry(dir: &str, path: &Path, cap: u64) -> Option<Entry> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let len = metadata.len();
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some(Entry {
        name: format!("{dir}/{name}"),
        content: Content::File {
            path: path.to_path_buf(),
            len: len.min(cap),
            listed: len,
        },
    })
}

/// The daemon logs (`*.log`) written since `cutoff`, newest first, within the size caps.
fn log_entries(
    dir: &Path,
    cutoff: jiff::Timestamp,
    budget: &mut u64,
    notes: &mut Vec<String>,
) -> Vec<Entry> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(jiff::Timestamp, PathBuf)> = read
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "log"))
        .filter_map(|p| Some((modified(&p)?, p)))
        .filter(|(m, _)| *m >= cutoff)
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    capped(files.into_iter().map(|(_, p)| p), "logs", budget, notes)
}

fn guide_log_entries(
    core: &CoreHandle,
    cutoff: jiff::Timestamp,
    notes: &mut Vec<String>,
) -> Vec<Entry> {
    let guider = core.guider();
    let Ok(mut logs) = guider.logs() else {
        return Vec::new();
    };
    logs.retain(|l| l.source == GuideLogSourceDto::Internal && l.modified_at.0 >= cutoff);
    logs.sort_by_key(|l| std::cmp::Reverse(l.modified_at.0));
    let paths = logs
        .iter()
        .filter_map(|l| guider.guide_log_file(&l.name).ok().map(|(_, p)| p));
    let mut budget = MAX_GUIDE_LOG_TOTAL_BYTES;
    capped(paths, "guide-logs", &mut budget, notes)
}

/// Entries of `paths` (in order) until the `budget` of bytes is used up.
fn capped(
    paths: impl Iterator<Item = PathBuf>,
    dir: &str,
    budget: &mut u64,
    notes: &mut Vec<String>,
) -> Vec<Entry> {
    let mut out = Vec::new();
    for path in paths {
        let Some(mut entry) = file_entry(dir, &path, MAX_LOG_FILE_BYTES) else {
            continue;
        };
        let Content::File { len, .. } = &mut entry.content else {
            continue;
        };
        let left = *budget;
        if left == 0 {
            notes.push(format!(
                "{} omitted: the {dir} size cap was reached",
                entry.name
            ));
            continue;
        }
        if *len > left {
            notes.push(format!(
                "{} shortened to its newest {left} bytes",
                entry.name
            ));
            *len = left;
        }
        *budget -= *len;
        out.push(entry);
    }
    out
}

fn modified(path: &Path) -> Option<jiff::Timestamp> {
    let m = fs::metadata(path).ok()?.modified().ok()?;
    jiff::Timestamp::try_from(m).ok()
}

fn readme(
    core: &CoreHandle,
    options: BundleOptions,
    now: jiff::Timestamp,
    entries: &[Entry],
    notes: &[String],
) -> String {
    let mut s = format!(
        "Ferrosky diagnostics bundle\n\
         ===========================\n\n\
         Created:  {now} (UTC, the daemon host's clock)\n\
         Instance: {} (port {})\n\
         Version:  {}\n\
         Options:  days={}, includeGuideLogs={}, includeIncidents={}, includeLocation={}\n\n\
         Review this archive before sharing it with a bug report. Optional incident archives\n\
         can include guide-camera images and session metadata.\n\n\
         Contents\n\
         --------\n\
         summary.json          version, build, OS, CPU, memory, disk, uptime, instance, time\n\
         config.toml           effective daemon configuration (secrets redacted)\n\
         profiles/active.json  active profile (equipment, site, guiding and other settings)\n\
         profiles/list.json    all profiles (names and ids)\n\
         equipment.json        device slots, connection state, properties, discovery results,\n\
                               USB devices (VID/PID), serial ports and device claims\n\
         state.json            guider status, settings and algorithms, coach, imaging state,\n\
                               recent jobs and recent events\n\
         updates.json          installed version, channel and the last update\n\
         sequence.json         the sequence that was started last, if any\n\
         reports/              session reports of the last days\n\
         logs/                 daemon logs of the last days, newest first. activity.<date>.log\n\
                               tells what happened, step by step: start there.\n\
                               ring-buffer.txt is the in-memory log of this run\n\
         guide-logs/           the internal guider's guide logs of the last days\n\
         incidents/            guiding incident list (and archives when requested)\n\
         crash/                panic reports of the daemon\n\n\
         Files\n\
         -----\n",
        core.instance().name,
        core.instance().port,
        env!("CARGO_PKG_VERSION"),
        options.days,
        options.include_guide_logs,
        options.include_incidents,
        options.include_location,
    );
    for e in entries {
        let (size, estimated) = e.size();
        let _ = writeln!(
            s,
            "{} ({}{size} bytes)",
            e.name,
            if estimated { "about " } else { "" }
        );
    }
    s.push_str("README.txt\n\nRedacted and masked\n-------------------\n");
    for rule in redact::rules(options.include_location, options.include_site_names) {
        let _ = writeln!(s, "- {rule}");
    }
    if !notes.is_empty() {
        s.push_str("\nLimits\n------\n");
        for note in notes {
            let _ = writeln!(s, "- {note}");
        }
    }
    s
}

// ---- zip (blocking) -------------------------------------------------------------------------

/// Mask a text stream in chunks of whole lines (lines longer than [`MAX_LINE_BYTES`] are
/// split) and write it to `out`. Memory stays at about one chunk.
fn mask_stream(
    mut reader: impl BufRead,
    masker: &Masker,
    out: &mut impl Write,
) -> std::io::Result<()> {
    let mut chunk = Vec::with_capacity(MASK_CHUNK_BYTES);
    loop {
        let n = (&mut reader)
            .take(MAX_LINE_BYTES)
            .read_until(b'\n', &mut chunk)?;
        if (n == 0 || chunk.len() >= MASK_CHUNK_BYTES) && !chunk.is_empty() {
            out.write_all(masker.text(&String::from_utf8_lossy(&chunk)).as_bytes())?;
            chunk.clear();
        }
        if n == 0 {
            return Ok(());
        }
    }
}

/// The newest `len` bytes of a text file, from a line start when shortened, and the number of
/// bytes left out.
fn open_tail(path: &Path, len: u64) -> std::io::Result<(BufReader<std::io::Take<fs::File>>, u64)> {
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    let skip = size.saturating_sub(len);
    file.seek(SeekFrom::Start(skip))?;
    let mut reader = BufReader::new(file.take(len));
    let mut dropped = 0;
    if skip > 0 {
        let mut partial = Vec::new();
        dropped = (&mut reader)
            .take(MAX_LINE_BYTES)
            .read_until(b'\n', &mut partial)? as u64;
    }
    Ok((reader, skip + dropped))
}

/// Write the masked newest `len` bytes of a text file.
fn write_tail(path: &Path, len: u64, masker: &Masker, out: &mut impl Write) -> std::io::Result<()> {
    match open_tail(path, len) {
        Ok((reader, left_out)) => {
            if left_out > 0 {
                writeln!(
                    out,
                    "[... the first {left_out} bytes of this file are not included ...]"
                )?;
            }
            mask_stream(reader, masker, out)
        }
        Err(e) => writeln!(out, "(the file could not be read: {e})"),
    }
}

fn zip_time() -> zip::DateTime {
    let now = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let field = |v: i8| u8::try_from(v).unwrap_or(0);
    zip::DateTime::from_date_and_time(
        u16::try_from(now.year()).unwrap_or(1980),
        field(now.month()),
        field(now.day()),
        field(now.hour()),
        field(now.minute()),
        field(now.second()),
    )
    .unwrap_or_default()
}

/// Fetches one incident archive by ID.
type Fetch<'a> = dyn FnMut(&str) -> anyhow::Result<Vec<u8>> + 'a;

fn write_zip(
    entries: Vec<Entry>,
    masker: &Masker,
    out: Box<dyn Write + Send>,
    fetch: &mut Fetch<'_>,
) -> anyhow::Result<()> {
    let time = zip_time();
    let text_options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(6))
        .last_modified_time(time);
    let stored = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(time);
    let mut zip = ZipWriter::new_stream(out);
    let mut names = HashSet::new();
    for entry in entries {
        match entry.content {
            Content::Text(text) => {
                zip.start_file(unique_name(&mut names, &entry.name), text_options)?;
                zip.write_all(text.as_bytes())?;
            }
            Content::File { path, len, listed } => {
                let grown = fs::metadata(&path).map_or(0, |m| m.len().saturating_sub(listed));
                let len = len + grown.min(MAX_LOG_GROWTH_BYTES);
                zip.start_file(unique_name(&mut names, &entry.name), text_options)?;
                write_tail(&path, len, masker, &mut zip)?;
            }
            Content::Incident { id, .. } => match fetch(&id) {
                // one archive in memory at a time, released before the next is fetched
                Ok(bytes) => {
                    zip.start_file(unique_name(&mut names, &entry.name), stored)?;
                    write_incident_zip(bytes, masker, &mut zip, text_options)?;
                }
                Err(error) => {
                    let name = format!("incidents/{}.error.txt", safe_name(&id));
                    zip.start_file(unique_name(&mut names, &name), text_options)?;
                    zip.write_all(
                        masker
                            .text(&format!(
                                "The incident archive could not be read: {error}\n"
                            ))
                            .as_bytes(),
                    )?;
                }
            },
        }
    }
    zip.finish()?.flush()?;
    Ok(())
}

/// True for the incident archive entries that are masked (by extension).
fn is_text_entry(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| TEXT_EXTENSIONS.iter().any(|t| e.eq_ignore_ascii_case(t)))
}

fn write_incident_zip(
    bytes: Vec<u8>,
    masker: &Masker,
    out: impl Write,
    text_options: SimpleFileOptions,
) -> anyhow::Result<()> {
    let mut source = ZipArchive::new(Cursor::new(bytes))?;
    let mut zip = ZipWriter::new_stream(out);
    for index in 0..source.len() {
        let file = source.by_index(index)?;
        let name = file.name()?.into_owned();
        if !is_text_entry(&name) {
            // images and other binary data are copied unchanged
            zip.raw_copy_file(file)?;
            continue;
        }
        zip.start_file(name.as_str(), text_options)?;
        if file.size() > MAX_LOG_FILE_BYTES {
            zip.write_all(
                b"(the incident file was omitted because it exceeds the diagnostics size limit)\n",
            )?;
        } else if file.size() <= MAX_PARSED_JSON_BYTES
            && Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            let mut raw = Vec::new();
            file.take(MAX_PARSED_JSON_BYTES).read_to_end(&mut raw)?;
            let text = match serde_json::from_slice(&raw) {
                Ok(value) => masker.json(value, !masker.masks_location()),
                Err(_) => masker.text(&String::from_utf8_lossy(&raw)),
            };
            zip.write_all(text.as_bytes())?;
        } else {
            mask_stream(
                BufReader::new(file.take(MAX_LOG_FILE_BYTES)),
                masker,
                &mut zip,
            )?;
        }
    }
    zip.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_defaults_and_limits() {
        let o = BundleOptions::from_dto(&DiagnosticsOptions::default());
        assert_eq!(o, BundleOptions::default());
        assert_eq!(o.days, 3);
        assert!(o.include_guide_logs && !o.include_incidents && !o.include_location);
        assert!(!o.include_site_names);
        let o = BundleOptions::from_dto(&DiagnosticsOptions {
            days: Some(99),
            include_guide_logs: Some(false),
            include_incidents: Some(true),
            include_location: Some(true),
            include_site_names: Some(true),
        });
        assert_eq!(o.days, MAX_DAYS);
        assert_eq!(BundleOptions::from_dto(&o.to_dto()), o);
        let zero = BundleOptions::from_dto(&DiagnosticsOptions {
            days: Some(0),
            ..DiagnosticsOptions::default()
        });
        assert_eq!(zero.days, 1);
    }

    #[test]
    fn log_selection_is_newest_first_recent_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "ferroskyd.2026-12-01.log",
            "ferroskyd.2026-12-02.log",
            "x.txt",
        ] {
            fs::write(dir.path().join(name), "line\n").unwrap();
        }
        let mut notes = Vec::new();
        let past = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(1);
        let mut budget = MAX_LOG_TOTAL_BYTES;
        let entries = log_entries(dir.path(), past, &mut budget, &mut notes);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert_eq!(budget, MAX_LOG_TOTAL_BYTES - 10);
        assert!(
            names
                .iter()
                .all(|n| n.starts_with("logs/") && n.rsplit('.').next() == Some("log"))
        );
        // a cutoff in the future drops everything
        let future = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1);
        assert!(log_entries(dir.path(), future, &mut budget, &mut notes).is_empty());
        // the shared budget shortens, then omits
        let paths = vec![dir.path().join("ferroskyd.2026-12-01.log"); 3];
        let mut budget = 7;
        let capped = capped(paths.into_iter(), "logs", &mut budget, &mut notes);
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[1].size(), (2, false));
        assert_eq!(budget, 0);
        assert_eq!(notes.len(), 2, "{notes:?}");
    }

    fn tail(path: &Path, len: u64, masker: &Masker) -> String {
        let mut out = Vec::new();
        write_tail(path, len, masker, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn tail_starts_at_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        fs::write(&path, "first line\nsecond line\nthird\n").unwrap();
        let masker = Masker::default();
        assert_eq!(
            tail(&path, 100, &masker),
            "first line\nsecond line\nthird\n"
        );
        let t = tail(&path, 14, &masker);
        assert!(t.ends_with("\nthird\n"), "{t}");
        assert!(t.starts_with("[... the first 23 bytes"), "{t}");
        assert!(!t.contains("second"), "{t}");
        assert!(tail(&dir.path().join("missing.log"), 10, &masker).starts_with("(the file"));
    }

    #[test]
    fn streamed_masking_matches_whole_text_masking() {
        let masker = Masker::new(Some("/home/jane".into())).with_location(48.137_154, 11.575_382);
        let line = "2026-12-01T10:00:00Z INFO token=abc123 file=/home/jane/x site 48.13715\n";
        let text = line.repeat(MASK_CHUNK_BYTES / line.len() * 3 + 7);
        let mut out = Vec::new();
        mask_stream(text.as_bytes(), &masker, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), masker.text(&text));
        // an overlong line is split but still masked
        let long = format!(
            "{} token=xyz\n",
            "a".repeat(usize::try_from(MAX_LINE_BYTES).unwrap() + 5)
        );
        let mut out = Vec::new();
        mask_stream(long.as_bytes(), &masker, &mut out).unwrap();
        assert!(!String::from_utf8(out).unwrap().contains("xyz"));
    }

    fn incident_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut incident = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in files {
            incident
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            incident.write_all(content).unwrap();
        }
        incident.finish().unwrap().into_inner()
    }

    fn read_zip(bytes: Vec<u8>) -> ZipArchive<Cursor<Vec<u8>>> {
        ZipArchive::new(Cursor::new(bytes)).unwrap()
    }

    fn read_entry(zip: &mut ZipArchive<Cursor<Vec<u8>>>, name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        zip.by_name(name).unwrap().read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn zip_holds_masked_files() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("ferroskyd.log");
        fs::write(&log, "token=abc at /home/jane/x\n").unwrap();
        let binary_with_secret_text = b"\x00\x01token=binary-kept";
        let archive = incident_zip(&[
            ("app-log.txt", b"Authorization: Bearer incident-token"),
            ("settings.json", br#"{"password":"incident-password"}"#),
            ("context.fits", b"example image bytes"),
            ("frame.bin", binary_with_secret_text),
        ]);
        let entries = vec![
            Entry::text("summary.json", "{}".into()),
            Entry {
                name: "logs/ferroskyd.log".into(),
                content: Content::File {
                    path: log,
                    len: 100,
                    listed: 100,
                },
            },
            Entry {
                name: "incidents/a.zip".into(),
                content: Content::Incident {
                    id: "a".into(),
                    estimate: 0,
                },
            },
            Entry {
                name: "incidents/b.zip".into(),
                content: Content::Incident {
                    id: "b".into(),
                    estimate: 0,
                },
            },
        ];
        let masker = Masker::new(Some("/home/jane".into()));
        let buf = SharedBuf::default();
        let mut fetched = Vec::new();
        let mut fetch = |id: &str| {
            fetched.push(id.to_owned());
            if id == "a" {
                Ok(archive.clone())
            } else {
                Err(anyhow::anyhow!("gone at /home/jane/incidents"))
            }
        };
        write_zip(entries, &masker, Box::new(buf.clone()), &mut fetch).unwrap();
        assert_eq!(fetched, ["a", "b"]);
        let mut zip = read_zip(std::mem::take(&mut *buf.0.lock()));
        assert_eq!(zip.len(), 4);
        assert_eq!(
            String::from_utf8(read_entry(&mut zip, "logs/ferroskyd.log")).unwrap(),
            format!("token={} at ~/x\n", redact::REDACTED)
        );
        let error = String::from_utf8(read_entry(&mut zip, "incidents/b.error.txt")).unwrap();
        assert!(
            error.contains("could not be read: gone at ~/incidents"),
            "{error}"
        );
        let mut inner = read_zip(read_entry(&mut zip, "incidents/a.zip"));
        assert_eq!(
            read_entry(&mut inner, "app-log.txt"),
            b"Authorization: Bearer <redacted>"
        );
        let settings: Value =
            serde_json::from_slice(&read_entry(&mut inner, "settings.json")).unwrap();
        assert_eq!(settings["password"], "<redacted>");
        assert_eq!(
            read_entry(&mut inner, "context.fits"),
            b"example image bytes"
        );
        // binary entries are copied unchanged
        assert_eq!(read_entry(&mut inner, "frame.bin"), binary_with_secret_text);
    }

    #[test]
    fn entry_names_are_unique() {
        let mut taken = HashSet::new();
        assert_eq!(
            unique_name(&mut taken, "incidents/a_b.zip"),
            "incidents/a_b.zip"
        );
        assert_eq!(
            unique_name(&mut taken, "incidents/a_b.zip"),
            "incidents/a_b-2.zip"
        );
        assert_eq!(
            unique_name(&mut taken, "incidents/a_b.zip"),
            "incidents/a_b-3.zip"
        );
        assert_eq!(unique_name(&mut taken, "x.y/README"), "x.y/README");
        assert_eq!(unique_name(&mut taken, "x.y/README"), "x.y/README-2");
        // `a b` and `a_b` both become `a_b`
        assert_eq!(safe_name("a b"), safe_name("a_b"));
    }

    #[test]
    fn one_bundle_per_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let first = BuildGuard::try_acquire(dir.path()).unwrap();
        assert!(BuildGuard::try_acquire(dir.path()).is_none());
        let other = tempfile::tempdir().unwrap();
        assert!(BuildGuard::try_acquire(other.path()).is_some());
        drop(first);
        assert!(BuildGuard::try_acquire(dir.path()).is_some());
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(safe_name("rig-2_a"), "rig-2_a");
        assert_eq!(safe_name("../x y"), "___x_y");
        assert!(truncate("é".repeat(DETAIL_CHARS)).ends_with('…'));
    }
}
