// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugin host (P1: T164 store and install jobs, T165 supervisor, T167 channel).
//!
//! [`PluginHost`] owns the plugin store under `<data>/plugins`, one supervisor per plugin and the
//! plugin channels. Install, update, rollback and remove run as jobs (kinds [`INSTALL_JOB`],
//! [`UPDATE_JOB`], [`ROLLBACK_JOB`], [`REMOVE_JOB`]); everything else is immediate. The REST
//! routes (T168) and plugin tokens (T166) build on this API.

mod catalog;
pub mod channel;
mod install;
pub mod logs;
mod settings;
pub mod store;
mod streams;
mod supervisor;
pub mod tokens;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use ferrosky_core::bus::Emitter;
use ferrosky_core::error::ErrorKind;
use ferrosky_plugin_meta::{
    CatalogIndex, Extensions, PackageError, Permissions, PluginManifest, PluginScope,
    current_target, unpack,
};
use ferrosky_proto::plugin::{
    Health, MAX_BODY_LEN, MAX_HEADERS, PluginLogEvent, PluginRunState, PluginStateEvent,
    ProxyRequest, Register,
};
use futures::future::BoxFuture;
use parking_lot::{Mutex, RwLock};
use serde::Serialize;
use tokio::sync::watch;

use crate::events::ProfileEvent;
use crate::jobs::{JobError, JobManager, JobOutcome, JobSnapshot, JobSpec};
pub use catalog::{CatalogSource, OFFICIAL_KEY, OFFICIAL_URL};
pub use channel::{Channel, ChannelError, InstructionRun, InstructionUpdate};
pub use store::{GrantedPermissions, PluginRecord, StateFile, Store, TrustLevel};
pub use streams::{CameraSource, STREAM_JOB_KIND};
use supervisor::{LaunchSpec, Supervisor, SupervisorEnv};
pub use tokens::PluginTokenRegistry;

/// Job kind of an install.
pub const INSTALL_JOB: &str = "plugin.install";
/// Job kind of an update.
pub const UPDATE_JOB: &str = "plugin.update";
/// Job kind of a rollback.
pub const ROLLBACK_JOB: &str = "plugin.rollback";
/// Job kind of a removal.
pub const REMOVE_JOB: &str = "plugin.remove";

/// Event of the plugin host, published on the application bus.
#[derive(Clone, Debug)]
pub enum PluginEvent {
    /// `plugin.state` (state key: plugin id).
    State(PluginStateEvent),
    /// `plugin.log` (opt-in, rate-limited).
    Log(PluginLogEvent),
    /// `plugin.<plugin>.<name>`: an event the plugin published on its channel (rate-limited).
    Custom {
        /// Plugin id.
        plugin: String,
        /// Event name (`[A-Za-z0-9_.-]{1,64}`).
        name: String,
        /// Payload.
        data: serde_json::Value,
    },
}

/// True when a catalogue release installs on this daemon: its Ferrosky range matches, it speaks
/// this plugin protocol and it has an archive for the daemon's target.
#[must_use]
pub fn release_installable(release: &ferrosky_plugin_meta::CatalogRelease) -> bool {
    install::release_compatible(release, &install::daemon_version())
}

/// Mints and revokes the ephemeral plugin tokens (T166). Without one, plugins get an empty
/// `FERROSKY_TOKEN`.
pub trait PluginTokens: Send + Sync {
    /// Mint a token for a starting plugin. Never log it.
    fn mint(
        &self,
        id: &str,
        manifest: &PluginManifest,
        granted: &GrantedPermissions,
    ) -> Option<String>;
    /// Revoke the plugin's token (called whenever its process run ends).
    fn revoke(&self, id: &str);
}

/// Timing and size limits of the host. The defaults follow the P1 decisions; tests shorten them.
#[derive(Clone, Debug)]
pub struct PluginHostOptions {
    /// Delays before the 1st, 2nd and later restarts after a crash (1 s, 5 s, 30 s).
    pub restart_delays: [Duration; 3],
    /// Window for counting crashes (10 min).
    pub crash_window: Duration,
    /// Crashes within the window that make the plugin `failed` (3).
    pub max_crashes: usize,
    /// Time between `shutdown` and the kill (7 s).
    pub stop_grace: Duration,
    /// Heartbeat interval (10 s).
    pub heartbeat: Duration,
    /// Missed heartbeats before a restart (3).
    pub missed_heartbeats: u32,
    /// Time for the plugin to connect and say hello (10 s).
    pub hello_timeout: Duration,
    /// Timeout of a proxied request (30 s).
    pub request_timeout: Duration,
    /// Log rotation size (4 MiB).
    pub log_max_bytes: u64,
    /// Rotated log files kept (2).
    pub log_keep: usize,
    /// `plugin.log` events per plugin and second (20).
    pub log_events_per_s: u32,
    /// Custom `plugin.<id>.*` events per plugin and second (50).
    pub plugin_events_per_s: u32,
    /// Slots of a frame stream (8).
    pub frame_slots: u32,
}

impl Default for PluginHostOptions {
    fn default() -> Self {
        Self {
            restart_delays: [
                Duration::from_secs(1),
                Duration::from_secs(5),
                Duration::from_secs(30),
            ],
            crash_window: Duration::from_secs(600),
            max_crashes: 3,
            // More than the 5 s the SDK gives running functions to clean up.
            stop_grace: Duration::from_secs(7),
            heartbeat: Duration::from_millis(ferrosky_proto::plugin::DEFAULT_HEARTBEAT_MS),
            missed_heartbeats: 3,
            hello_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(30),
            log_max_bytes: 4 * 1024 * 1024,
            log_keep: 2,
            log_events_per_s: 20,
            plugin_events_per_s: 50,
            frame_slots: ferrosky_framering::DEFAULT_SLOTS,
        }
    }
}

/// Everything [`PluginHost::new`] needs.
pub struct PluginHostDeps {
    /// Instance data directory; the store lives in `<data>/plugins`, plugin data in
    /// `<data>/plugin-data/<id>`.
    pub data_dir: PathBuf,
    /// Instance log directory; plugin logs go to `<logs>/plugins/<id>.log`.
    pub logs_dir: PathBuf,
    /// Instance runtime directory; Unix sockets go to `<runtime>/plugins/<id>.sock`.
    pub runtime_dir: PathBuf,
    /// Instance name (part of the Windows pipe name).
    pub instance: String,
    /// Loopback API base URL passed as `FERROSKY_URL`.
    pub api_url: String,
    /// Certificate file of the API when it uses HTTPS, passed as `FERROSKY_CERTIFICATE`.
    pub certificate: Option<PathBuf>,
    /// Event sink.
    pub events: Emitter<PluginEvent>,
    /// Job manager for install, update, rollback and remove.
    pub jobs: JobManager,
    /// HTTP client for catalogue downloads.
    pub http: reqwest::Client,
    /// The catalogue to use.
    pub catalog: Option<CatalogSource>,
    /// Limits.
    pub options: PluginHostOptions,
}

/// Errors of plugin operations. [`PluginError::reason`] gives the stable API reason.
#[derive(Debug, Clone, thiserror::Error)]
pub enum PluginError {
    /// No such plugin (or catalogue entry or release).
    #[error("{0}")]
    Unknown(String),
    /// The plugin is installed already (or already at this version).
    #[error("{message}")]
    AlreadyInstalled {
        /// Its id.
        id: String,
        /// What the caller can do.
        message: String,
    },
    /// The plugin does not fit this daemon (range, protocol, target).
    #[error("{0}")]
    Incompatible(String),
    /// Signature missing or invalid.
    #[error("{0}")]
    SignatureInvalid(String),
    /// Sha256 differs from the catalogue.
    #[error("{0}")]
    HashMismatch(String),
    /// A running sequence uses the plugin.
    #[error("plugin {0} is in use by a running sequence")]
    InUse(String),
    /// Another job for the plugin runs.
    #[error("another job for plugin {0} is running")]
    Busy(String),
    /// The plugin is not running or did not answer.
    #[error("{0}")]
    Unavailable(String),
    /// The plugin lacks a permission.
    #[error("{0}")]
    PermissionDenied(String),
    /// The archive or request is malformed.
    #[error("{0}")]
    Invalid(String),
    /// The plugin has no kept previous version.
    #[error("plugin {0} has no previous version to roll back to")]
    NoPreviousVersion(String),
    /// No catalogue is loaded.
    #[error("no plugin catalogue is available")]
    NoCatalog,
    /// The downloaded catalogue has a wrong signature or content, or is older than the saved one.
    #[error("the plugin catalogue was refused: {0}")]
    CatalogInvalid(String),
    /// A download failed.
    #[error("download failed: {0}")]
    Download(String),
    /// File system failure.
    #[error("i/o error: {0}")]
    Io(String),
    /// The job was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// The job could not start.
    #[error(transparent)]
    Job(#[from] JobError),
}

impl PluginError {
    /// Stable API reason id (`plugin-unknown`, ...), if any.
    #[must_use]
    pub fn reason(&self) -> Option<&'static str> {
        Some(match self {
            Self::Unknown(_) => "plugin-unknown",
            Self::AlreadyInstalled { .. } => "plugin-already-installed",
            Self::Invalid(_) => "plugin-invalid",
            Self::NoPreviousVersion(_) => "plugin-no-previous-version",
            Self::NoCatalog => "plugin-catalog-unavailable",
            Self::Incompatible(_) => "plugin-incompatible",
            Self::SignatureInvalid(_) => "plugin-signature-invalid",
            Self::HashMismatch(_) => "plugin-hash-mismatch",
            Self::InUse(_) => "plugin-in-use",
            Self::Busy(_) => "plugin-busy",
            Self::Unavailable(_) => "plugin-unavailable",
            Self::PermissionDenied(_) => "plugin-permission-denied",
            Self::CatalogInvalid(_) => "plugin-catalog-invalid",
            Self::Download(_) => "plugin-download-failed",
            _ => return None,
        })
    }

    /// Error category (maps to the HTTP status).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Unknown(_) => ErrorKind::NotFound,
            Self::AlreadyInstalled { .. }
            | Self::InUse(_)
            | Self::Busy(_)
            | Self::NoPreviousVersion(_)
            | Self::Job(JobError::ShuttingDown) => ErrorKind::Conflict,
            Self::Incompatible(_) => ErrorKind::NotSupported,
            Self::SignatureInvalid(_)
            | Self::HashMismatch(_)
            | Self::Invalid(_)
            | Self::CatalogInvalid(_)
            | Self::PermissionDenied(_) => ErrorKind::InvalidArgument,
            Self::Unavailable(_) => ErrorKind::Disconnected,
            Self::NoCatalog | Self::Download(_) | Self::Io(_) => ErrorKind::Io,
            Self::Cancelled => ErrorKind::Cancelled,
            Self::Job(_) => ErrorKind::Busy,
        }
    }

    fn into_outcome(self, id: Option<&str>) -> JobOutcome {
        if matches!(self, Self::Cancelled) {
            return JobOutcome::Cancelled;
        }
        let outcome = JobOutcome::Failed {
            kind: self.kind(),
            message: self.to_string(),
            extra: serde_json::Map::new(),
        };
        match self.reason() {
            Some(reason) => {
                outcome.with_reason(reason, id.map(|id| ("plugin".to_owned(), id.to_owned())))
            }
            None => outcome,
        }
    }
}

impl From<PackageError> for PluginError {
    fn from(e: PackageError) -> Self {
        let text = e.to_string();
        match e {
            PackageError::Sha256Mismatch { .. } | PackageError::ChangedAfterVerify => {
                Self::HashMismatch(text)
            }
            PackageError::SignatureFile(_)
            | PackageError::PublicKey(_)
            | PackageError::BadSignature(_) => Self::SignatureInvalid(text),
            PackageError::IncompatibleFerrosky { .. }
            | PackageError::ProtocolMismatch { .. }
            | PackageError::NoEntryForTarget(_) => Self::Incompatible(text),
            PackageError::Io(_) => Self::Io(text),
            _ => Self::Invalid(text),
        }
    }
}

impl From<std::io::Error> for PluginError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

/// Where an install or update takes its package from.
#[derive(Clone, Debug)]
pub enum InstallSource {
    /// A catalogue release: the given version, or the newest compatible one.
    Catalog {
        /// Plugin id.
        id: String,
        /// Version; `None` picks the newest compatible release.
        version: Option<String>,
    },
    /// A local archive (an upload) with `<path>.minisig` next to it.
    Archive {
        /// Archive path.
        path: PathBuf,
        /// The author's minisign public key; needed when the id is not in the catalogue.
        public_key: Option<String>,
    },
}

/// What the user is asked to approve before an install or update completes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    /// Plugin id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Version being installed.
    pub version: String,
    /// Version being replaced (updates).
    pub update_from: Option<String>,
    /// Trust level.
    pub trust: TrustLevel,
    /// Highest API scope.
    pub scope: PluginScope,
    /// Requested permissions.
    pub permissions: Permissions,
}

/// Asks for approval; `None` declines (the job ends cancelled).
pub type ApprovalFn =
    Arc<dyn Fn(PermissionRequest) -> BoxFuture<'static, Option<GrantedPermissions>> + Send + Sync>;

/// How an install or update gets its permissions approved.
#[derive(Clone, Default)]
pub enum Approval {
    /// Grant everything requested (`?acceptPermissions=true`, tests).
    #[default]
    AcceptAll,
    /// Ask (for example with a prompt); the answer is cut down to the request.
    Ask(ApprovalFn),
}

impl std::fmt::Debug for Approval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AcceptAll => "AcceptAll",
            Self::Ask(_) => "Ask",
        })
    }
}

/// An install request.
#[derive(Clone, Debug)]
pub struct InstallRequest {
    /// Package source.
    pub source: InstallSource,
    /// Permission approval.
    pub approval: Approval,
    /// Enable (and start) the plugin after installing.
    pub enable: bool,
}

/// A proxied HTTP call for a plugin route.
#[derive(Clone, Debug, Default)]
pub struct ProxyCall {
    /// Method (upper case).
    pub method: String,
    /// Path below `/plugins/{id}/api`, starting with `/`.
    pub path: String,
    /// Raw query without `?`.
    pub query: Option<String>,
    /// Forwarded headers (lower-case names).
    pub headers: BTreeMap<String, String>,
    /// Body, at most [`MAX_BODY_LEN`] bytes.
    pub body: Vec<u8>,
}

/// The plugin's answer to a [`ProxyCall`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyReply {
    /// HTTP status.
    pub status: u16,
    /// Headers (lower-case names).
    pub headers: BTreeMap<String, String>,
    /// Body.
    pub body: Vec<u8>,
}

/// Point-in-time view of an installed plugin.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    /// Plugin id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Active version.
    pub version: String,
    /// Kept previous version (rollback target).
    pub previous_version: Option<String>,
    /// SPDX licence.
    pub license: String,
    /// Source repository.
    pub repository: String,
    /// Trust level of the active version.
    pub trust: TrustLevel,
    /// Starts with the daemon.
    pub enabled: bool,
    /// Process state.
    pub state: PluginStateEvent,
    /// Highest API scope requested.
    pub scope: PluginScope,
    /// Requested permissions.
    pub permissions: Permissions,
    /// Granted permissions.
    pub granted: GrantedPermissions,
    /// Declared extensions.
    pub extensions: Extensions,
    /// Extensions the running plugin registered.
    pub registered: Option<Register>,
    /// Last health report.
    pub health: Option<Health>,
    /// A running sequence uses the plugin.
    pub in_use: bool,
}

/// The cached catalogue index.
#[derive(Clone, Debug)]
pub struct CachedCatalog {
    /// The index.
    pub index: Arc<CatalogIndex>,
    /// Its signature was verified with the embedded key.
    pub verified: bool,
}

#[derive(Clone)]
struct Installed {
    version: String,
    manifest: Arc<PluginManifest>,
}

struct HostInner {
    env: Arc<SupervisorEnv>,
    store: Store,
    jobs: JobManager,
    http: reqwest::Client,
    state: Mutex<StateFile>,
    state_write: Mutex<()>,
    installed: Mutex<BTreeMap<String, Installed>>,
    sups: Mutex<HashMap<String, Arc<Supervisor>>>,
    busy: Mutex<HashSet<String>>,
    in_use: Mutex<HashMap<String, usize>>,
    catalog: RwLock<Option<CachedCatalog>>,
    catalog_source: Option<CatalogSource>,
    catalog_refresh: tokio::sync::Mutex<()>,
}

/// Marks a plugin as used by a running sequence while alive (see [`PluginHost::mark_in_use`]).
pub struct InUseGuard {
    host: Arc<HostInner>,
    id: String,
}

impl Drop for InUseGuard {
    fn drop(&mut self) {
        let mut m = self.host.in_use.lock();
        if let Some(n) = m.get_mut(&self.id) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.id);
            }
        }
    }
}

struct BusyGuard {
    host: Arc<HostInner>,
    id: String,
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.host.busy.lock().remove(&self.id);
    }
}

/// Handle of the plugin host. Cheap to clone.
#[derive(Clone)]
pub struct PluginHost(Arc<HostInner>);

impl PluginHost {
    /// Create the host. Nothing is started until [`Self::start_enabled`].
    #[must_use]
    pub fn new(deps: PluginHostDeps) -> Self {
        // A daemon that crashed left its frame rings behind.
        ferrosky_framering::remove_stale(&deps.instance);
        let env = Arc::new(SupervisorEnv {
            instance: deps.instance,
            runtime_dir: deps.runtime_dir,
            logs_dir: deps.logs_dir.join("plugins"),
            plugin_data_root: deps.data_dir.join("plugin-data"),
            api_url: deps.api_url,
            certificate: deps.certificate,
            events: deps.events,
            options: deps.options,
            tokens: RwLock::new(None),
            profiles: RwLock::new(None),
            profile_events: RwLock::new(None),
            cameras: RwLock::new(None),
            jobs: deps.jobs.clone(),
        });
        Self(Arc::new(HostInner {
            env,
            store: Store::new(deps.data_dir.join("plugins")),
            jobs: deps.jobs,
            http: deps.http,
            catalog_source: deps.catalog,
            catalog_refresh: tokio::sync::Mutex::new(()),
            state: Mutex::new(StateFile::default()),
            state_write: Mutex::new(()),
            installed: Mutex::new(BTreeMap::new()),
            sups: Mutex::new(HashMap::new()),
            busy: Mutex::new(HashSet::new()),
            in_use: Mutex::new(HashMap::new()),
            catalog: RwLock::new(None),
        }))
    }

    /// Load the store and start every enabled plugin. Plugins whose files are unreadable are
    /// skipped with a warning.
    pub async fn start_enabled(&self) -> Result<(), PluginError> {
        self.load_catalog().await;
        let store = self.0.store.clone();
        let (state, installed) = tokio::task::spawn_blocking(move || {
            // Uploads whose job died with the previous daemon.
            if let Err(error) = std::fs::remove_dir_all(store.uploads_dir())
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(%error, "cannot remove stale plugin uploads");
            }
            let state = store.load_state()?;
            let mut installed = BTreeMap::new();
            for id in store.installed()? {
                let Some(version) = store.current(&id)? else {
                    continue;
                };
                match store.manifest(&id, &version) {
                    Ok(m) => {
                        installed.insert(
                            id,
                            Installed {
                                version,
                                manifest: Arc::new(m),
                            },
                        );
                    }
                    Err(error) => {
                        tracing::warn!(plugin = %id, %error, "unreadable plugin manifest; skipped");
                    }
                }
            }
            Ok::<_, std::io::Error>((state, installed))
        })
        .await
        .map_err(|e| PluginError::Io(e.to_string()))??;
        let enabled: Vec<String> = installed
            .keys()
            .filter(|id| state.plugins.get(*id).is_some_and(|r| r.enabled))
            .cloned()
            .collect();
        *self.0.state.lock() = state;
        *self.0.installed.lock() = installed;
        for id in enabled {
            if let Err(error) = self.launch(&id).await {
                tracing::warn!(plugin = %id, %error, "plugin not started");
            }
        }
        Ok(())
    }

    /// Stop every plugin (`shutdown`, then kill after `grace` or the stop grace, whichever is
    /// shorter). Used at daemon shutdown.
    pub async fn stop_all(&self, grace: Duration) {
        let sups: Vec<Arc<Supervisor>> = self.0.sups.lock().values().cloned().collect();
        let all = futures::future::join_all(sups.iter().map(|s| s.stop()));
        if tokio::time::timeout(grace, all).await.is_err() {
            tracing::warn!("plugins did not stop in time; killing them");
        }
        // Dropping the supervisors kills whatever still runs.
        self.0.sups.lock().clear();
    }

    /// Install the plugin token minter (T166).
    pub fn set_tokens(&self, tokens: Arc<dyn PluginTokens>) {
        *self.0.env.tokens.write() = Some(tokens);
    }

    /// Where a change of settings by a plugin is announced to the clients.
    pub fn set_profile_events(&self, events: Emitter<ProfileEvent>) {
        *self.0.env.profile_events.write() = Some(events);
    }

    /// Where frame streams find the connected cameras.
    pub fn set_cameras(&self, cameras: CameraSource) {
        *self.0.env.cameras.write() = Some(cameras);
    }

    /// Replace the cached catalogue index.
    pub fn set_catalog(&self, index: CatalogIndex, verified: bool) {
        *self.0.catalog.write() = Some(CachedCatalog {
            index: Arc::new(index),
            verified,
        });
    }

    /// The cached catalogue index.
    #[must_use]
    pub fn catalog(&self) -> Option<CachedCatalog> {
        self.0.catalog.read().clone()
    }

    /// Address of the catalogue, if one is set up.
    #[must_use]
    pub fn catalog_url(&self) -> Option<&str> {
        self.0
            .catalog_source
            .as_ref()
            .map(|source| source.url.as_str())
    }

    /// The plugin store.
    #[must_use]
    pub fn store(&self) -> &Store {
        &self.0.store
    }

    /// Directory of the plugin logs.
    #[must_use]
    pub fn logs_dir(&self) -> &Path {
        &self.0.env.logs_dir
    }

    /// Installed plugins, sorted by id.
    #[must_use]
    pub fn list(&self) -> Vec<PluginInfo> {
        let ids: Vec<String> = self.0.installed.lock().keys().cloned().collect();
        ids.iter().filter_map(|id| self.get(id)).collect()
    }

    /// One installed plugin.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<PluginInfo> {
        let inst = self.0.installed.lock().get(id).cloned()?;
        let record = self
            .0
            .state
            .lock()
            .plugins
            .get(id)
            .cloned()
            .unwrap_or_default();
        let sup = self.0.sups.lock().get(id).cloned();
        let state = sup.as_ref().map_or_else(
            || PluginStateEvent {
                id: id.to_owned(),
                state: PluginRunState::Stopped,
                version: Some(inst.version.clone()),
                pid: None,
                crashes: 0,
                restart_in_ms: None,
                error: None,
            },
            |s| s.status(),
        );
        let m = &inst.manifest;
        Some(PluginInfo {
            id: id.to_owned(),
            name: m.name.clone(),
            version: inst.version.clone(),
            previous_version: record.previous.clone(),
            license: m.license.clone(),
            repository: m.repository.clone(),
            trust: record.trust,
            enabled: record.enabled,
            state,
            scope: m.scope,
            permissions: m.permissions.clone(),
            granted: record.granted.clone(),
            extensions: m.extensions.clone(),
            registered: sup.as_ref().and_then(|s| s.registered()),
            health: sup.as_ref().and_then(|s| s.health()),
            in_use: self.in_use(id),
        })
    }

    /// Watch a plugin's process state (creates its idle supervisor if needed).
    pub fn subscribe(&self, id: &str) -> Result<watch::Receiver<PluginStateEvent>, PluginError> {
        self.require_installed(id)?;
        Ok(self.supervisor(id).subscribe())
    }

    /// The channel of a running plugin (for sequencer instructions and triggers).
    #[must_use]
    pub fn channel(&self, id: &str) -> Option<Arc<Channel>> {
        self.0.sups.lock().get(id).and_then(|s| s.channel())
    }

    /// Mark a plugin as used by a running sequence until the guard drops. While marked, update,
    /// rollback, remove, disable and stop fail with `plugin-in-use`.
    #[must_use]
    pub fn mark_in_use(&self, id: &str) -> InUseGuard {
        *self.0.in_use.lock().entry(id.to_owned()).or_insert(0) += 1;
        InUseGuard {
            host: self.0.clone(),
            id: id.to_owned(),
        }
    }

    /// True while a sequence holds the plugin.
    #[must_use]
    pub fn in_use(&self, id: &str) -> bool {
        self.0.in_use.lock().contains_key(id)
    }

    /// True while a job changes the plugin's files.
    #[must_use]
    pub fn is_busy(&self, id: &str) -> bool {
        self.0.busy.lock().contains(id)
    }

    /// Start an install job.
    ///
    /// Fails immediately with `plugin-busy`, an unknown catalogue entry, an already installed id
    /// or an unreadable archive; everything else (download, verification, approval, unpacking)
    /// fails the job.
    pub async fn install(&self, req: InstallRequest) -> Result<JobSnapshot, PluginError> {
        let id = match &req.source {
            InstallSource::Catalog { id, .. } => {
                if !store::valid_id(id) {
                    return Err(PluginError::Unknown(format!("invalid plugin id {id}")));
                }
                let catalog = self.catalog().ok_or(PluginError::NoCatalog)?;
                if catalog.index.entry(id).is_none() {
                    return Err(PluginError::Unknown(format!(
                        "{id} is not in the catalogue"
                    )));
                }
                id.clone()
            }
            InstallSource::Archive { path, .. } => self.peek_id(path).await?,
        };
        if self.0.installed.lock().contains_key(&id) {
            return Err(PluginError::AlreadyInstalled {
                message: format!("plugin {id} is already installed; update it instead"),
                id,
            });
        }
        let guard = self.acquire(&id)?;
        let host = self.clone();
        let snap = self.0.jobs.spawn(
            JobSpec {
                kind: INSTALL_JOB,
                resources: Vec::new(),
                preempt: false,
            },
            move |ctx| async move {
                let _guard = guard;
                let r = host
                    .install_job(&id, req, &ctx.token, |f, m| ctx.progress(Some(f), Some(m)))
                    .await;
                match r {
                    Ok(v) => JobOutcome::Succeeded(v),
                    Err(e) => e.into_outcome(Some(&id)),
                }
            },
        )?;
        Ok(snap)
    }

    /// Start an update job. The previous version is kept for [`Self::rollback`].
    pub async fn update(
        &self,
        id: &str,
        source: InstallSource,
        approval: Approval,
    ) -> Result<JobSnapshot, PluginError> {
        self.require_installed(id)?;
        if let InstallSource::Catalog { id: cid, .. } = &source
            && cid != id
        {
            return Err(PluginError::Invalid(format!(
                "catalogue id {cid} does not match {id}"
            )));
        }
        if matches!(source, InstallSource::Catalog { .. }) {
            let catalog = self.catalog().ok_or(PluginError::NoCatalog)?;
            if catalog.index.entry(id).is_none() {
                return Err(PluginError::Unknown(format!(
                    "{id} is not in the catalogue"
                )));
            }
        }
        if let InstallSource::Archive { path, .. } = &source {
            let peek = self.peek_id(path).await?;
            if peek != id {
                return Err(PluginError::Invalid(format!(
                    "the archive holds plugin {peek}, not {id}"
                )));
            }
        }
        self.require_not_in_use(id)?;
        let guard = self.acquire(id)?;
        let host = self.clone();
        let id = id.to_owned();
        let snap = self.0.jobs.spawn(
            JobSpec {
                kind: UPDATE_JOB,
                resources: Vec::new(),
                preempt: false,
            },
            move |ctx| async move {
                let _guard = guard;
                let r = host
                    .update_job(&id, source, approval, &ctx.token, |f, m| {
                        ctx.progress(Some(f), Some(m));
                    })
                    .await;
                match r {
                    Ok(v) => JobOutcome::Succeeded(v),
                    Err(e) => e.into_outcome(Some(&id)),
                }
            },
        )?;
        Ok(snap)
    }

    /// Start a rollback job to the kept previous version.
    pub fn rollback(&self, id: &str) -> Result<JobSnapshot, PluginError> {
        self.require_installed(id)?;
        self.require_not_in_use(id)?;
        if self
            .0
            .state
            .lock()
            .plugins
            .get(id)
            .and_then(|r| r.previous.as_ref())
            .is_none()
        {
            return Err(PluginError::NoPreviousVersion(id.to_owned()));
        }
        let guard = self.acquire(id)?;
        let host = self.clone();
        let id = id.to_owned();
        Ok(self.0.jobs.spawn(
            JobSpec {
                kind: ROLLBACK_JOB,
                resources: Vec::new(),
                preempt: false,
            },
            move |_ctx| async move {
                let _guard = guard;
                match host.rollback_job(&id).await {
                    Ok(v) => JobOutcome::Succeeded(v),
                    Err(e) => e.into_outcome(Some(&id)),
                }
            },
        )?)
    }

    /// Start a removal job (stops the plugin and deletes its files; its plugin data and logs
    /// stay).
    pub fn remove(&self, id: &str) -> Result<JobSnapshot, PluginError> {
        self.require_installed(id)?;
        self.require_not_in_use(id)?;
        let guard = self.acquire(id)?;
        let host = self.clone();
        let id = id.to_owned();
        Ok(self.0.jobs.spawn(
            JobSpec {
                kind: REMOVE_JOB,
                resources: Vec::new(),
                preempt: false,
            },
            move |_ctx| async move {
                let _guard = guard;
                match host.remove_job(&id).await {
                    Ok(v) => JobOutcome::Succeeded(v),
                    Err(e) => e.into_outcome(Some(&id)),
                }
            },
        )?)
    }

    /// Enable the plugin (persisted) and start it.
    pub async fn enable(&self, id: &str) -> Result<PluginInfo, PluginError> {
        self.require_installed(id)?;
        self.require_not_busy(id)?;
        self.0
            .state
            .lock()
            .plugins
            .entry(id.to_owned())
            .or_default()
            .enabled = true;
        self.persist().await?;
        // Launching a running plugin restarts it, which would break a sequence.
        if !(self.in_use(id) && self.is_running(id)) {
            self.launch(id).await?;
        }
        self.get(id)
            .ok_or_else(|| PluginError::Unknown(id.to_owned()))
    }

    /// Disable the plugin (persisted) and stop it.
    pub async fn disable(&self, id: &str) -> Result<PluginInfo, PluginError> {
        self.require_installed(id)?;
        self.require_not_in_use(id)?;
        self.require_not_busy(id)?;
        self.0
            .state
            .lock()
            .plugins
            .entry(id.to_owned())
            .or_default()
            .enabled = false;
        self.persist().await?;
        self.supervisor(id).stop().await;
        self.get(id)
            .ok_or_else(|| PluginError::Unknown(id.to_owned()))
    }

    /// Start (or restart after `failed`) the plugin without changing `enabled`. Returns once the
    /// supervisor took the command; follow `plugin.state` for the outcome. A running plugin is
    /// restarted, so this fails while a sequence uses it.
    pub async fn start(&self, id: &str) -> Result<PluginInfo, PluginError> {
        self.require_installed(id)?;
        if self.is_running(id) {
            self.require_not_in_use(id)?;
        }
        self.require_not_busy(id)?;
        self.launch(id).await?;
        self.get(id)
            .ok_or_else(|| PluginError::Unknown(id.to_owned()))
    }

    /// Stop the plugin without changing `enabled`; returns after the process exited.
    pub async fn stop(&self, id: &str) -> Result<PluginInfo, PluginError> {
        self.require_installed(id)?;
        self.require_not_in_use(id)?;
        self.supervisor(id).stop().await;
        self.get(id)
            .ok_or_else(|| PluginError::Unknown(id.to_owned()))
    }

    /// The last `tail` lines (at most [`logs::MAX_TAIL`]) of the plugin's log, oldest first.
    pub async fn logs(&self, id: &str, tail: usize) -> Result<Vec<String>, PluginError> {
        self.require_installed(id)?;
        let dir = self.0.env.logs_dir.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || logs::tail(&dir, &id, tail))
            .await
            .map_err(|e| PluginError::Io(e.to_string()))?
            .map_err(PluginError::from)
    }

    /// Proxy an HTTP call to a running plugin. Fails with `plugin-unavailable` when the plugin
    /// does not run, closes its channel or does not answer within the request timeout.
    pub async fn proxy_request(
        &self,
        id: &str,
        call: ProxyCall,
    ) -> Result<ProxyReply, PluginError> {
        self.require_installed(id)?;
        if call.body.len() > MAX_BODY_LEN {
            return Err(PluginError::Invalid(format!(
                "request body exceeds {MAX_BODY_LEN} bytes"
            )));
        }
        if call.headers.len() > MAX_HEADERS || !call.path.starts_with('/') {
            return Err(PluginError::Invalid("invalid proxied request".into()));
        }
        let ch = self
            .channel(id)
            .ok_or_else(|| PluginError::Unavailable(format!("plugin {id} is not running")))?;
        let b64 = base64::engine::general_purpose::STANDARD;
        let req = ProxyRequest {
            id: 0,
            method: call.method,
            path: call.path,
            query: call.query,
            headers: call.headers,
            body: (!call.body.is_empty()).then(|| b64.encode(&call.body)),
        };
        let resp = ch.request(req).await.map_err(|e| match e {
            ChannelError::Timeout => {
                PluginError::Unavailable(format!("plugin {id} did not answer in time"))
            }
            other => PluginError::Unavailable(format!("plugin {id}: {other}")),
        })?;
        let body = match resp.body {
            Some(b) => b64.decode(b.as_bytes()).map_err(|_| {
                PluginError::Unavailable(format!("plugin {id} sent an undecodable body"))
            })?,
            None => Vec::new(),
        };
        if body.len() > MAX_BODY_LEN || resp.headers.len() > MAX_HEADERS {
            return Err(PluginError::Unavailable(format!(
                "plugin {id} sent an oversized response"
            )));
        }
        Ok(ProxyReply {
            status: resp.status,
            headers: resp.headers,
            body,
        })
    }

    // ----- internals -----

    fn require_installed(&self, id: &str) -> Result<(), PluginError> {
        if self.0.installed.lock().contains_key(id) {
            Ok(())
        } else {
            Err(PluginError::Unknown(format!(
                "plugin {id} is not installed"
            )))
        }
    }

    fn require_not_in_use(&self, id: &str) -> Result<(), PluginError> {
        if self.in_use(id) {
            Err(PluginError::InUse(id.to_owned()))
        } else {
            Ok(())
        }
    }

    fn require_not_busy(&self, id: &str) -> Result<(), PluginError> {
        if self.is_busy(id) {
            Err(PluginError::Busy(id.to_owned()))
        } else {
            Ok(())
        }
    }

    fn acquire(&self, id: &str) -> Result<BusyGuard, PluginError> {
        if !self.0.busy.lock().insert(id.to_owned()) {
            return Err(PluginError::Busy(id.to_owned()));
        }
        Ok(BusyGuard {
            host: self.0.clone(),
            id: id.to_owned(),
        })
    }

    fn supervisor(&self, id: &str) -> Arc<Supervisor> {
        self.0
            .sups
            .lock()
            .entry(id.to_owned())
            .or_insert_with(|| Arc::new(Supervisor::new(id, self.0.env.clone())))
            .clone()
    }

    async fn peek_id(&self, path: &Path) -> Result<String, PluginError> {
        let p = path.to_owned();
        let manifest = tokio::task::spawn_blocking(move || ferrosky_plugin_meta::read_manifest(&p))
            .await
            .map_err(|e| PluginError::Io(e.to_string()))??;
        if !store::valid_id(&manifest.id) {
            return Err(PluginError::Invalid(format!(
                "invalid plugin id {}",
                manifest.id
            )));
        }
        Ok(manifest.id)
    }

    /// Write `state.toml` with the latest in-memory state.
    async fn persist(&self) -> Result<(), PluginError> {
        let inner = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let _w = inner.state_write.lock();
            let snapshot = inner.state.lock().clone();
            inner.store.save_state(&snapshot)
        })
        .await
        .map_err(|e| PluginError::Io(e.to_string()))?
        .map_err(PluginError::from)
    }

    fn launch_spec(&self, id: &str) -> Result<LaunchSpec, PluginError> {
        let inst = self
            .0
            .installed
            .lock()
            .get(id)
            .cloned()
            .ok_or_else(|| PluginError::Unknown(format!("plugin {id} is not installed")))?;
        let entry = inst.manifest.entry_for(current_target()).ok_or_else(|| {
            PluginError::Incompatible(format!(
                "plugin {id} has no executable for {}",
                current_target()
            ))
        })?;
        let dir = self.0.store.version_dir(id, &inst.version);
        let granted = self
            .0
            .state
            .lock()
            .plugins
            .get(id)
            .map_or_else(GrantedPermissions::default, |r| r.granted.clone());
        Ok(LaunchSpec {
            version: inst.version.clone(),
            entry: dir.join(entry),
            dir,
            manifest: inst.manifest,
            granted,
        })
    }

    async fn launch(&self, id: &str) -> Result<(), PluginError> {
        let spec = self.launch_spec(id)?;
        self.supervisor(id).start(spec).await;
        Ok(())
    }

    fn is_running(&self, id: &str) -> bool {
        self.0
            .sups
            .lock()
            .get(id)
            .is_some_and(|s| s.status().state == PluginRunState::Running)
    }

    fn is_active(&self, id: &str) -> bool {
        self.0.sups.lock().get(id).is_some_and(|s| {
            matches!(
                s.status().state,
                PluginRunState::Starting | PluginRunState::Running
            )
        })
    }

    async fn approve(
        approval: &Approval,
        req: PermissionRequest,
        manifest: &PluginManifest,
        cancel: &ferrosky_core::CancellationToken,
    ) -> Result<GrantedPermissions, PluginError> {
        match approval {
            Approval::AcceptAll => Ok(GrantedPermissions::all_of(manifest)),
            Approval::Ask(ask) => tokio::select! {
                answer = ask(req) => answer
                    .map(|g| g.limited_to(manifest))
                    .ok_or(PluginError::Cancelled),
                () = cancel.cancelled() => Err(PluginError::Cancelled),
            },
        }
    }

    async fn prepare(
        &self,
        id: &str,
        source: InstallSource,
        cancel: &ferrosky_core::CancellationToken,
    ) -> Result<install::Prepared, PluginError> {
        let catalog = self.catalog();
        match source {
            InstallSource::Catalog { id, version } => {
                let catalog = catalog.ok_or(PluginError::NoCatalog)?;
                let entry =
                    catalog.index.entry(&id).cloned().ok_or_else(|| {
                        PluginError::Unknown(format!("{id} is not in the catalogue"))
                    })?;
                install::prepare_catalog(
                    &self.0.http,
                    &self.0.store.downloads_dir(),
                    &entry,
                    version.as_deref(),
                    cancel,
                )
                .await
            }
            InstallSource::Archive { path, public_key } => {
                let installed_key = self
                    .0
                    .state
                    .lock()
                    .plugins
                    .get(id)
                    .and_then(|r| r.key.clone());
                tokio::task::spawn_blocking(move || {
                    install::prepare_archive(
                        &path,
                        public_key.as_deref(),
                        installed_key.as_deref(),
                        catalog.as_ref().map(|c| c.index.as_ref()),
                    )
                })
                .await
                .map_err(|e| PluginError::Io(e.to_string()))?
            }
        }
    }

    /// Unpack into `<id>/<version>`, replacing a stale directory of that version.
    async fn unpack_version(&self, prepared: install::Prepared) -> Result<(), PluginError> {
        let store = self.0.store.clone();
        tokio::task::spawn_blocking(move || {
            let m = &prepared.verified.manifest;
            let dest = store.version_dir(&m.id, &m.version);
            if dest.exists() {
                std::fs::remove_dir_all(&dest)?;
            }
            unpack(&prepared.verified, &dest)?;
            Ok::<(), PluginError>(())
        })
        .await
        .map_err(|e| PluginError::Io(e.to_string()))?
    }

    async fn install_job(
        &self,
        id: &str,
        req: InstallRequest,
        cancel: &ferrosky_core::CancellationToken,
        progress: impl Fn(f64, &str),
    ) -> Result<serde_json::Value, PluginError> {
        progress(0.1, "fetching and verifying");
        let prepared = self.prepare(id, req.source, cancel).await?;
        let manifest = Arc::new(prepared.verified.manifest.clone());
        if manifest.id != id {
            return Err(PluginError::Invalid(format!(
                "the package holds plugin {}, not {id}",
                manifest.id
            )));
        }
        let trust = prepared.trust;
        let key = prepared.key.clone();
        progress(0.5, "waiting for permission approval");
        let granted = Self::approve(
            &req.approval,
            PermissionRequest {
                id: id.to_owned(),
                name: manifest.name.clone(),
                version: manifest.version.clone(),
                update_from: None,
                trust,
                scope: manifest.scope,
                permissions: manifest.permissions.clone(),
            },
            &manifest,
            cancel,
        )
        .await?;
        if cancel.is_cancelled() {
            return Err(PluginError::Cancelled);
        }
        progress(0.7, "unpacking");
        self.unpack_version(prepared).await?;
        let store = self.0.store.clone();
        let (pid, version) = (id.to_owned(), manifest.version.clone());
        tokio::task::spawn_blocking(move || {
            store.set_current(&pid, &version)?;
            store.prune(&pid, &[&version])
        })
        .await
        .map_err(|e| PluginError::Io(e.to_string()))??;
        self.0.state.lock().plugins.insert(
            id.to_owned(),
            PluginRecord {
                enabled: req.enable,
                trust,
                granted,
                previous: None,
                previous_trust: None,
                key: Some(key),
            },
        );
        self.0.installed.lock().insert(
            id.to_owned(),
            Installed {
                version: manifest.version.clone(),
                manifest: manifest.clone(),
            },
        );
        self.persist().await?;
        if req.enable {
            self.launch(id).await?;
        }
        Ok(serde_json::json!({ "id": id, "version": manifest.version, "trust": trust }))
    }

    async fn update_job(
        &self,
        id: &str,
        source: InstallSource,
        approval: Approval,
        cancel: &ferrosky_core::CancellationToken,
        progress: impl Fn(f64, &str),
    ) -> Result<serde_json::Value, PluginError> {
        progress(0.1, "fetching and verifying");
        let prepared = self.prepare(id, source, cancel).await?;
        let manifest = Arc::new(prepared.verified.manifest.clone());
        if manifest.id != id {
            return Err(PluginError::Invalid(format!(
                "the package holds plugin {}, not {id}",
                manifest.id
            )));
        }
        let old = self
            .0
            .installed
            .lock()
            .get(id)
            .cloned()
            .ok_or_else(|| PluginError::Unknown(format!("plugin {id} is not installed")))?;
        if old.version == manifest.version {
            return Err(PluginError::AlreadyInstalled {
                id: id.to_owned(),
                message: format!("plugin {id} is already at version {}", old.version),
            });
        }
        let trust = prepared.trust;
        let key = prepared.key.clone();
        progress(0.4, "waiting for permission approval");
        let granted = Self::approve(
            &approval,
            PermissionRequest {
                id: id.to_owned(),
                name: manifest.name.clone(),
                version: manifest.version.clone(),
                update_from: Some(old.version.clone()),
                trust,
                scope: manifest.scope,
                permissions: manifest.permissions.clone(),
            },
            &manifest,
            cancel,
        )
        .await?;
        if cancel.is_cancelled() {
            return Err(PluginError::Cancelled);
        }
        self.require_not_in_use(id)?;
        progress(0.6, "unpacking");
        self.unpack_version(prepared).await?;
        let was_active = self.is_active(id);
        progress(0.8, "switching versions");
        self.supervisor(id).stop().await;
        let store = self.0.store.clone();
        let (pid, new_v, old_v) = (id.to_owned(), manifest.version.clone(), old.version.clone());
        tokio::task::spawn_blocking(move || {
            store.set_current(&pid, &new_v)?;
            store.prune(&pid, &[&new_v, &old_v])
        })
        .await
        .map_err(|e| PluginError::Io(e.to_string()))??;
        let enabled = {
            let mut st = self.0.state.lock();
            let rec = st.plugins.entry(id.to_owned()).or_default();
            rec.previous_trust = Some(rec.trust);
            rec.previous = Some(old.version.clone());
            rec.trust = trust;
            rec.key = Some(key);
            rec.granted = granted;
            rec.enabled
        };
        self.0.installed.lock().insert(
            id.to_owned(),
            Installed {
                version: manifest.version.clone(),
                manifest: manifest.clone(),
            },
        );
        self.persist().await?;
        if was_active || enabled {
            self.launch(id).await?;
        }
        Ok(serde_json::json!({
            "id": id,
            "version": manifest.version,
            "previousVersion": old.version,
            "trust": trust,
        }))
    }

    async fn rollback_job(&self, id: &str) -> Result<serde_json::Value, PluginError> {
        let (previous, previous_trust) = {
            let st = self.0.state.lock();
            let rec = st.plugins.get(id);
            (
                rec.and_then(|r| r.previous.clone()),
                rec.and_then(|r| r.previous_trust),
            )
        };
        let previous = previous.ok_or_else(|| PluginError::NoPreviousVersion(id.to_owned()))?;
        let current = self
            .0
            .installed
            .lock()
            .get(id)
            .map(|i| i.version.clone())
            .ok_or_else(|| PluginError::Unknown(format!("plugin {id} is not installed")))?;
        let store = self.0.store.clone();
        let (pid, prev) = (id.to_owned(), previous.clone());
        let manifest = tokio::task::spawn_blocking(move || {
            if !store.version_dir(&pid, &prev).is_dir() {
                return Err(PluginError::NoPreviousVersion(pid));
            }
            store.manifest(&pid, &prev).map_err(PluginError::from)
        })
        .await
        .map_err(|e| PluginError::Io(e.to_string()))??;
        self.require_not_in_use(id)?;
        let was_active = self.is_active(id);
        self.supervisor(id).stop().await;
        let store = self.0.store.clone();
        let (pid, prev) = (id.to_owned(), previous.clone());
        tokio::task::spawn_blocking(move || store.set_current(&pid, &prev))
            .await
            .map_err(|e| PluginError::Io(e.to_string()))??;
        let enabled = {
            let mut st = self.0.state.lock();
            let rec = st.plugins.entry(id.to_owned()).or_default();
            let cur_trust = rec.trust;
            rec.trust = previous_trust.unwrap_or_default();
            rec.previous_trust = Some(cur_trust);
            rec.previous = Some(current.clone());
            rec.granted = rec.granted.clone().limited_to(&manifest);
            rec.enabled
        };
        self.0.installed.lock().insert(
            id.to_owned(),
            Installed {
                version: previous.clone(),
                manifest: Arc::new(manifest),
            },
        );
        self.persist().await?;
        if was_active || enabled {
            self.launch(id).await?;
        }
        Ok(serde_json::json!({ "id": id, "version": previous, "previousVersion": current }))
    }

    async fn remove_job(&self, id: &str) -> Result<serde_json::Value, PluginError> {
        self.require_not_in_use(id)?;
        let sup = self.0.sups.lock().get(id).cloned();
        if let Some(sup) = sup {
            sup.stop().await;
        }
        self.0.sups.lock().remove(id);
        let store = self.0.store.clone();
        let pid = id.to_owned();
        tokio::task::spawn_blocking(move || store.remove(&pid))
            .await
            .map_err(|e| PluginError::Io(e.to_string()))??;
        self.0.state.lock().plugins.remove(id);
        self.0.installed.lock().remove(id);
        self.persist().await?;
        Ok(serde_json::json!({ "id": id }))
    }
}
