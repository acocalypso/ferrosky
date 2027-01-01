// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The application core: owns every service and offers the job-starting operations used by
//! the API (and later MCP), independent of HTTP transport.

#[path = "autofocus_jobs.rs"]
mod autofocus_jobs;
#[path = "dome_shutter.rs"]
mod dome_shutter;
#[path = "equipment_profile.rs"]
mod equipment_profile;
#[path = "indi_jobs.rs"]
mod indi_jobs;
#[path = "landscapes.rs"]
mod landscapes;
#[path = "livestack_jobs.rs"]
mod livestack_jobs;
#[path = "mount_tilt.rs"]
mod mount_tilt;
#[path = "notification_jobs.rs"]
mod notification_jobs;
#[path = "observatory_jobs.rs"]
mod observatory_jobs;
pub use dome_shutter::{SHUTTER_CLOSE_KIND, SHUTTER_OPEN_KIND, Secured, UnsafeWatch};
#[path = "framing_file.rs"]
mod framing_file;
#[path = "open_job.rs"]
mod open_job;
#[path = "platesolvers.rs"]
mod platesolvers;
#[path = "polar_adapters.rs"]
mod polar_adapters;
#[path = "polar_adjuster_jobs.rs"]
mod polar_adjuster_jobs;
#[path = "safety_jobs.rs"]
mod safety_jobs;
#[path = "surveys.rs"]
mod surveys;
pub use surveys::{SurveyImage, survey_properties};
#[path = "sync_jobs.rs"]
mod sync_jobs;

pub use crate::indi::server::IndiServerAction;
pub use autofocus_jobs::{AutofocusJobError, AutofocusReportError, StepPreview};
pub use framing_file::{FRAMING_FILE_JOB, FramingSource};
pub use livestack_jobs::LivestackJobError;
pub use mount_tilt::{DEFAULT_TILT_POINTS, TiltOptions};
pub use notification_jobs::NotificationJobError;
pub use observatory_jobs::{CenterOptions, DEFAULT_CENTER_ATTEMPTS};
pub use open_job::{OPEN_JOB_KIND, OpenOptions};
pub use platesolvers::{INSTALL_JOB as SKYSHOT_INSTALL_JOB, SolverIndexError, skyshot_package};
pub use safety_jobs::{SECURE_JOB_KIND, STOP_JOB_KIND, SecureOptions};
pub use sync_jobs::{SiteSyncError, TimeSyncFailure, distance_km};

use crate::config::DaemonConfig;
use crate::events::{Event, JournalEntry, ProfileEvent, from_equipment};
use crate::guider::{DitherOverrides, GuiderService, GuiderServiceDeps};
use crate::jobs::{JobCtx, JobError, JobManager, JobOutcome, JobSnapshot, JobSpec, ResourceId};
use crate::journal::Journal;
use crate::logging::LogHandle;
use crate::paths::Paths;
use crate::practice::{self, Practice};
use crate::prompt::PromptService;
use crate::shutdown::{ExitRequest, RunExit};
use crate::tokens::TokenStore;
use ferrosky_core::CancellationToken;
use ferrosky_core::bus::EventBus;
use ferrosky_core::clock::{Clock, OffsetClock, SystemClock};
use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind, HasErrorKind};
use ferrosky_core::frame::{Pixels, RawFrame, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::units::Angle;
use ferrosky_dev_sim::{SimConfig, SimProvider, provider as sim_ids};
use ferrosky_equipment::{
    CameraHandle, DeviceManager, DeviceProvider, GuideDirection, ManagerConfig, MountAxis,
    MountHandle, SlewTarget,
};
use ferrosky_guiding::{GuiderError, GuiderSource, GuiderState};
use ferrosky_imaging::{CameraSlot, CaptureRequest, ImagingDeps, ImagingError, ImagingService};
use ferrosky_platesolve::{Backend, Parity, SolveHint, Solver, SolverChain};
use ferrosky_profile::{FileFormat, GuidingSource, ProfileStore};
use ferrosky_proto::platesolve::{PlateParity, PlateSolveResult, PlateSolver};
use ferrosky_proto::{Coordinates, EpochDto, InstanceRole};
use ferrosky_sdk_host::Isolation;
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tokio::time::Instant;
use uuid::Uuid;

pub use ferrosky_platesolve::{Solution, SolveError, SolveOptions};

/// Capacity of the event bus (slow subscribers beyond this lose events and must resync).
const BUS_CAPACITY: usize = 65_536;
/// Capacity of the event journal (`resumeAfter` replay window).
const JOURNAL_CAPACITY: usize = 10_000;
/// A held jog axis is stopped after this long without a refresh (API.md section 7.2).
pub const JOG_DEADMAN: Duration = Duration::from_millis(1500);

/// Identity of this daemon instance (from `instance::acquire`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceIdentity {
    /// Instance name.
    pub name: String,
    /// Persistent instance id.
    pub id: Uuid,
    /// API port.
    pub port: u16,
}

/// Target of a focuser move.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FocuserTarget {
    /// Absolute position in steps.
    Absolute(i32),
    /// Relative to the current position.
    Relative(i32),
}

/// How a filter is chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilterSelector {
    /// Wheel slot.
    Slot(u16),
    /// Filter name (profile list first, then the wheel's own names).
    Name(String),
    /// Profile filter id.
    Id(Uuid),
}

/// Failure to start or perform a plate solve of a catalog image.
#[derive(Debug, thiserror::Error)]
pub enum PlateSolveError {
    /// No executable was configured for this daemon instance.
    #[error("plate solving is disabled")]
    Disabled,
    /// The catalog has no image with this id.
    #[error("image {0} was not found")]
    ImageNotFound(Uuid),
    /// The image is still in memory or was stored in an unsupported format.
    #[error("image {0} has no saved uncompressed FITS file")]
    NoSavedFits(Uuid),
    /// The solver could not produce a solution.
    #[error(transparent)]
    Solve(#[from] SolveError),
    /// The job could not be scheduled.
    #[error(transparent)]
    Job(#[from] JobError),
}

impl PlateSolveError {
    fn into_job_outcome(self) -> JobOutcome {
        let kind = match &self {
            Self::Disabled | Self::NoSavedFits(_) => ErrorKind::NotSupported,
            Self::ImageNotFound(_) => ErrorKind::NotFound,
            Self::Solve(error) => match error.root() {
                SolveError::NoSolution(_) => ErrorKind::NotFound,
                SolveError::Cancelled => ErrorKind::Cancelled,
                SolveError::Timeout => ErrorKind::Timeout,
                SolveError::InvalidRequest(_) | SolveError::InputHeader(_) => {
                    ErrorKind::InvalidArgument
                }
                SolveError::Io { .. } => ErrorKind::Io,
                _ => ErrorKind::Driver,
            },
            Self::Job(_) => ErrorKind::Internal,
        };
        failed(kind, self.to_string())
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Preemption {
    Never,
    Any,
    SameKind,
}

/// Everything [`Core::start`] needs.
pub struct CoreOptions {
    /// Daemon configuration.
    pub config: DaemonConfig,
    /// Instance paths (directories must exist).
    pub paths: Paths,
    /// Log handle from `logging::init`.
    pub log: LogHandle,
    /// Token registry.
    pub tokens: Arc<TokenStore>,
    /// Backends besides the simulator.
    pub extra_providers: Vec<Arc<dyn DeviceProvider>>,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Register the simulator and select `sim:*` devices for slots without a selection.
    /// The simulator is also registered when `config.sim` is present.
    pub sim: bool,
    /// Instance identity.
    pub instance: InstanceIdentity,
    /// Jog deadman time (default [`JOG_DEADMAN`]).
    pub jog_deadman: Duration,
    /// The service manager of the computer started the daemon.
    pub service: bool,
    /// The place among the instances of this computer.
    pub place: crate::instances::Place,
}

impl CoreOptions {
    /// Options with the system clock, no extra providers, no simulator.
    #[must_use]
    pub fn new(
        config: DaemonConfig,
        paths: Paths,
        log: LogHandle,
        tokens: Arc<TokenStore>,
        instance: InstanceIdentity,
    ) -> Self {
        Self {
            config,
            paths,
            log,
            tokens,
            extra_providers: Vec::new(),
            clock: Arc::new(SystemClock),
            sim: false,
            instance,
            jog_deadman: JOG_DEADMAN,
            service: false,
            place: crate::instances::Place::default(),
        }
    }
}

struct JogCmd {
    axis: MountAxis,
    rate_deg_s: f64,
}

struct PlateSolveInput {
    solver: Arc<SolverChain>,
    path: PathBuf,
}

struct CoreInner {
    equipment: Arc<DeviceManager>,
    indi: Arc<crate::indi::server::IndiServer>,
    profiles: Arc<ProfileStore>,
    survey_proxy: surveys::proxy::Proxy,
    /// One picture for the framing at a time: each may need as much disk space as the limit allows.
    framing_uploads: Arc<tokio::sync::Semaphore>,
    survey_root: std::path::PathBuf,
    client_data: crate::client_data::ClientDataStore,
    platform: crate::platform::PlatformProbes,
    usb: crate::usb::UsbInventory,
    device_names: crate::device_names::DeviceNames,
    imaging: ImagingService,
    guider: crate::guider::GuiderService,
    polar: crate::polar::PolarService,
    polar_adjuster: Arc<crate::polar_adjuster::PolarAdjusterService>,
    files: ferrosky_files::FileBrowser,
    raw_decoder: Option<ferrosky_raw::RawDecoder>,
    catalog: ferrosky_catalog::Catalog,
    iers: Option<Arc<ferrosky_astrometry::IersCache>>,
    platesolvers: platesolvers::PlateSolvers,
    jobs: JobManager,
    prompts: Arc<PromptService>,
    log: LogHandle,
    tokens: Arc<TokenStore>,
    bus: EventBus<Event>,
    journal: Arc<Journal<JournalEntry>>,
    activity: crate::activity::Activity,
    config: DaemonConfig,
    paths: Paths,
    clock: Arc<dyn Clock>,
    started_at: Timestamp,
    session_id: Uuid,
    shutdown: CancellationToken,
    exit: ExitRequest,
    instance: InstanceIdentity,
    jog_tx: mpsc::UnboundedSender<JogCmd>,
    sim_enabled: bool,
    practice: bool,
    sim_world: Option<Arc<ferrosky_dev_sim::SimWorld>>,
    step_previews: autofocus_jobs::StepPreviews,
    coord: crate::coord::CoordService,
    dome_follower: crate::dome_follow::DomeFollower,
    unsafe_watch: parking_lot::Mutex<dome_shutter::UnsafeWatch>,
    tilt: mount_tilt::TiltService,
    scheduler: Arc<crate::scheduler::SchedulerService>,
    notifications: crate::notifications::NotificationService,
    livestack: crate::livestack::LivestackService,
    gnss: crate::gnss::GnssService,
    time: Arc<crate::timesync::TimeService>,
    started: std::time::Instant,
    /// Mirror of the leader's mount and guider (group followers only).
    peer_mirror: Option<Arc<ferrosky_dev_peer::PeerMirror>>,
    /// Plugin host (P1).
    plugins: crate::plugins::PluginHost,
    plugin_tokens: Arc<crate::plugins::PluginTokenRegistry>,
    web: Arc<crate::web::WebInterface>,
    updates: Arc<crate::updates::Updates>,
    mcp: crate::mcp::McpSwitch,
    instances: crate::instances::Instances,
}

/// The service layer. Cheap to clone.
#[derive(Clone)]
pub struct CoreHandle(Arc<CoreInner>);

/// A handle that does not keep the services alive.
#[derive(Clone)]
pub(crate) struct WeakCore(std::sync::Weak<CoreInner>);

impl WeakCore {
    pub(crate) fn upgrade(&self) -> Option<CoreHandle> {
        self.0.upgrade().map(CoreHandle)
    }
}

/// Namespace of [`Core::start`].
pub struct Core;

/// Settings key and job resource name of a device slot (`guideCamera`, `filterWheel`, ...).
#[must_use]
pub fn slot_name(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Camera => "camera",
        DeviceKind::GuideCamera => "guideCamera",
        DeviceKind::Mount => "mount",
        DeviceKind::Focuser => "focuser",
        DeviceKind::FilterWheel => "filterWheel",
        DeviceKind::Rotator => "rotator",
        DeviceKind::Dome => "dome",
        DeviceKind::FlatDevice => "flatDevice",
        DeviceKind::Guider => "guider",
        DeviceKind::SafetyMonitor => "safetyMonitor",
        DeviceKind::Switch => "switch",
        DeviceKind::Weather => "weather",
    }
}

/// The resource of a temperature ramp. It is not the camera itself: exposures, focusing and
/// centering go on while the sensor cools down.
fn cooler_name(kind: DeviceKind) -> &'static str {
    if kind == DeviceKind::GuideCamera {
        "guideCameraCooler"
    } else {
        "cameraCooler"
    }
}

/// The filters as the wheel names them, without empty slots.
fn wheel_filters(
    caps: &ferrosky_equipment::FilterWheelCaps,
) -> Vec<ferrosky_profile::settings::FilterSettings> {
    (0..=u16::MAX)
        .zip(&caps.names)
        .filter(|(_, name)| !name.trim().is_empty())
        .map(|(slot, name)| ferrosky_profile::settings::FilterSettings {
            id: Uuid::now_v7(),
            name: name.trim().to_owned(),
            slot,
            focus_offset_steps: caps
                .focus_offsets
                .get(usize::from(slot))
                .copied()
                .unwrap_or(0),
            autofocus: None,
        })
        .collect()
}

fn failed(kind: ErrorKind, message: impl Into<String>) -> JobOutcome {
    if kind == ErrorKind::Cancelled {
        JobOutcome::Cancelled
    } else {
        JobOutcome::Failed {
            kind,
            message: message.into(),
            extra: Map::new(),
        }
    }
}

/// The outcome of a job a device made fail, with the reason of the error.
pub(crate) fn dev<T>(r: DeviceResult<T>) -> Result<T, JobOutcome> {
    r.map_err(|error| {
        let mut outcome = failed(error.kind, error.to_string());
        if let Some(reason) = error.reason.as_ref() {
            outcome = outcome.with_reason(
                &reason.id,
                reason.args.iter().map(|(k, v)| (k.clone(), v.clone())),
            );
        }
        if let JobOutcome::Failed { extra, .. } = &mut outcome
            && let Some(conflict) = error.source.as_ref().and_then(|source| {
                source.downcast_ref::<ferrosky_equipment::claims::DeviceClaimConflict>()
            })
        {
            extra.insert(
                "claimedBy".into(),
                json!({"instance": conflict.owner.instance, "pid": conflict.owner.pid}),
            );
        }
        outcome
    })
}

fn not_connected(what: &str) -> JobOutcome {
    failed(ErrorKind::NotConnected, format!("no {what} connected")).with_reason(
        "no-device-connected",
        [("device".to_owned(), what.replace(' ', "-"))],
    )
}

type JobResult = Result<Value, JobOutcome>;

impl Core {
    /// Build every service, wire the events, and connect `autoConnect` devices as jobs.
    ///
    /// Must run inside a tokio runtime.
    #[allow(
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        clippy::too_many_lines
    )]
    pub async fn start(opts: CoreOptions) -> anyhow::Result<CoreHandle> {
        let CoreOptions {
            config,
            paths,
            log,
            tokens,
            extra_providers,
            clock,
            sim,
            instance,
            jog_deadman,
            service,
            place,
        } = opts;
        let mut config = config;
        config.peers =
            crate::instances::group::resolve(config.peers.take(), &instance.name, &paths.data);
        let practice = practice::read(&paths.data);
        // Real devices next to `--sim` or `[sim]` are the choice of whoever set those.
        let strict_solver = practice == Practice::On && !sim && config.sim.is_none();
        if practice == Practice::On {
            practice::prepare(&mut config);
        }
        let sim = sim || practice == Practice::On;
        let instances = crate::instances::Instances::new(place, &paths.data);
        if let Some(peers) = &config.peers {
            peers
                .validate(&instance.name)
                .map_err(|error| anyhow::anyhow!("invalid [peers] configuration: {error}"))?;
        }

        // Every service reads the offset clock, so a time sync reaches imaging timestamps,
        // astrometry and the scheduler alike. The offset starts at zero.
        let offset_clock = Arc::new(OffsetClock::new(clock));
        let base_clock = offset_clock.clone();
        let clock: Arc<dyn Clock> = offset_clock.clone();
        let bus = EventBus::<Event>::new(BUS_CAPACITY, clock.clone());
        let journal = Arc::new(Journal::<JournalEntry>::new(JOURNAL_CAPACITY));
        spawn_journal_pump(&bus, journal.clone());
        let activity = crate::activity::Activity::open(&paths.logs, &paths.data);
        let activity_events = bus.subscribe();

        // Several instances show their profile side by side, so each starts with its own name.
        let first = match instance.name.as_str() {
            "default" => "Default",
            name => name,
        };
        let profiles = Arc::new(ProfileStore::open_named(
            &paths.profiles,
            clock.clone(),
            first,
        )?);
        let sim_enabled = sim || config.sim.is_some();
        if sim {
            seed_sim_selection(&profiles);
        } else if !sim_enabled {
            if practice == Practice::Leaving {
                drop_sim_devices(&profiles);
            }
            drop_sim_camera(&profiles);
        }
        if practice == Practice::Leaving {
            practice::left(&paths.data);
        }
        crate::instances::group::follow_mount(&profiles, config.peers.as_ref(), &paths.data);
        // A group follower mirrors the leader's mount and guider (ARCHITECTURE 15.3).
        let follower = config
            .peers
            .as_ref()
            .filter(|peers| peers.role.instance_role() == InstanceRole::Follower);
        let peer_mirror = follower.map(|_| ferrosky_dev_peer::PeerMirror::new(""));
        let peer_guider =
            follower.is_some_and(|peers| seed_follower_selection(&profiles, peers.mount));
        let settings = profiles.active().settings.clone();

        let manager = Arc::new(DeviceManager::new(ManagerConfig {
            emitter: bus.emitter(from_equipment),
            clock: clock.clone(),
            poll_interval: Duration::from_secs_f64(
                settings.app.polling_interval_s.clamp(0.05, 60.0),
            ),
            claims: Some(ferrosky_equipment::claims::ClaimConfig::new(
                paths.claim_runtime.join("device-locks"),
                instance.name.clone(),
            )),
            ..ManagerConfig::default()
        }));
        let mut simulator_solver = None;
        let mut sim_world = None;
        if sim_enabled {
            let cfg = SimConfig::from_value(config.sim.as_ref().unwrap_or(&Value::Null))
                .map_err(|e| anyhow::anyhow!("invalid [sim] configuration: {e}"))?;
            let provider = Arc::new(SimProvider::new(cfg));
            simulator_solver = Some(observatory_jobs::simulator_solver(
                provider.world().clone(),
                Arc::downgrade(&manager),
                strict_solver,
            ));
            sim_world = Some(provider.world().clone());
            manager.register_provider(provider);
        }
        let platesolvers =
            platesolvers::configure(config.platesolve.as_ref(), &paths.data, simulator_solver)
                .await?;
        // Startup only checks for an installed index; nothing is downloaded here.
        platesolvers.refresh().await;
        let direct_only = ferrosky_dev_alpaca::AlpacaConfig {
            discover: false,
            ..ferrosky_dev_alpaca::AlpacaConfig::default()
        };
        let alpaca = config.alpaca.as_ref().unwrap_or(&direct_only);
        let selected_profile = profiles.clone();
        let provider = ferrosky_dev_alpaca::AlpacaProvider::new(alpaca)
            .map_err(|error| anyhow::anyhow!("invalid [alpaca] configuration: {error}"))?
            .with_profile_endpoints(move || {
                selected_profile
                    .active()
                    .settings
                    .alpaca_hosts
                    .iter()
                    .filter_map(|input| ferrosky_profile::settings::normalize_alpaca_host(input))
                    .filter_map(|url| ferrosky_dev_alpaca::transport::Endpoint::new(url).ok())
                    .collect()
            });
        manager.register_provider(Arc::new(provider));
        let indi = Arc::new(
            crate::indi::server::IndiServer::new(config.indi.as_ref(), &paths.runtime)
                .map_err(|error| anyhow::anyhow!("invalid [indi] configuration: {error}"))?,
        );
        manager.register_provider(indi.clone());
        crate::native_devices::register(&manager, &profiles, config.files.raw_library.clone());
        if let Some(sdk) = &config.sdk {
            // The helpers are this program; see `ferroskyd --sdk-host`.
            let isolation = config
                .drivers
                .isolate
                .then(|| Isolation::new(&instance.name, ["--sdk-host"]));
            sdk.register(&manager, config.files.raw_library.clone(), isolation)
                .await?;
        }
        let mgen3_library = match &config.sdk {
            Some(sdk) => sdk.mgen3_library()?,
            None => None,
        };
        if config.ascom.enabled {
            #[cfg(windows)]
            manager.register_provider(Arc::new(ferrosky_ascom::AscomProvider));
            #[cfg(not(windows))]
            anyhow::bail!("the [ascom] backend is available only on Windows");
        }
        for p in extra_providers {
            manager.register_provider(p);
        }

        let mut deps = ImagingDeps::new(manager.clone(), profiles.clone(), paths.images.clone());
        deps.clock = clock.clone();
        deps.drive.clone_from(&paths.drive);
        deps.emitter = bus.emitter(Event::Imaging);
        let imaging = ImagingService::new(deps);
        let guider = configure_guider(
            &imaging,
            profiles.clone(),
            manager.clone(),
            &paths,
            &bus,
            peer_mirror.clone(),
            mgen3_library,
        );
        imaging.set_guider_rms_source(Some(guider.rms_source()));
        let roots = config.files.roots.clone();
        let iers_file = config.astrometry.iers_file.clone();
        let raw_library = config.files.raw_library.clone();
        let catalog_dir = config
            .catalog_dir
            .clone()
            .unwrap_or_else(|| paths.data.join("catalog"));
        let (files, iers, raw_decoder, catalog) =
            tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
                use anyhow::Context as _;
                let files = ferrosky_files::FileBrowser::open_roots(&roots)
                    .context("opening configured file roots")?;
                let iers = iers_file
                    .map(|path| {
                        let file = std::fs::File::open(&path)
                            .with_context(|| format!("opening IERS data {}", path.display()))?;
                        ferrosky_astrometry::IersCache::read(std::io::BufReader::new(file))
                            .map(Arc::new)
                            .context("reading IERS data")
                    })
                    .transpose()?;
                // A configured library must load; otherwise try the OS search path quietly.
                let raw_decoder = match raw_library.as_deref() {
                    Some(path) => Some(
                        ferrosky_raw::RawDecoder::load(Some(path))
                            .context("loading configured LibRaw library")?,
                    ),
                    None => ferrosky_raw::RawDecoder::load(None).ok(),
                };
                let catalog = ferrosky_catalog::Catalog::open_dir(&catalog_dir)
                    .context("loading catalogue packs")?;
                Ok((files, iers, raw_decoder, catalog))
            })
            .await??;

        let jobs = JobManager::new(
            bus.emitter(Event::Job),
            clock.clone(),
            Duration::from_secs(3600),
            500,
        );
        let prompts = Arc::new(PromptService::new(
            bus.emitter(Event::Prompt),
            clock.clone(),
        ));
        manager.register_provider(Arc::new(crate::manual_devices::ManualProvider::new(
            prompts.clone(),
            profiles.clone(),
        )));

        let shutdown = CancellationToken::new();
        let (jog_tx, jog_rx) = mpsc::unbounded_channel();
        tokio::spawn(jog_actor(
            manager.clone(),
            jog_rx,
            shutdown.clone(),
            jog_deadman,
        ));
        spawn_imaging_state_pump(&imaging, &bus, &shutdown);
        spawn_log_pump(&log, &bus, &shutdown);

        let session_id = Uuid::now_v7();
        let coord = crate::coord::CoordService::start(crate::coord::CoordDeps {
            peers: config.peers.clone(),
            instance: instance.clone(),
            session_id,
            bus: bus.clone(),
            tokens: tokens.clone(),
            equipment: manager.clone(),
            guider: guider.clone(),
            peer_mirror: peer_mirror.clone(),
            shutdown: shutdown.clone(),
        })?;
        if let (Some(link), Some(mirror)) = (coord.link(), &peer_mirror) {
            manager.register_provider(ferrosky_dev_peer::PeerProvider::new(
                link.clone(),
                mirror.clone(),
            ));
        }
        // Sequence captures obey the group's gate; every frame carries the group keywords.
        if coord.role() != InstanceRole::Standalone {
            imaging.set_capture_gate(Some(Arc::new(crate::coord::CoordGate::new(coord.clone()))));
        }
        let scheduler =
            crate::scheduler::SchedulerService::start(crate::scheduler::SchedulerDeps {
                data: paths.data.join("scheduler"),
                profiles: profiles.clone(),
                bus: bus.clone(),
                clock: clock.clone(),
                equipment: manager.clone(),
                iers: iers.clone(),
                shutdown: shutdown.clone(),
            })
            .await
            .map_err(|error| anyhow::anyhow!("opening the scheduler store: {error}"))?;
        imaging.set_extra_headers_source(Some(crate::scheduler::chain_headers(
            crate::coord::group_headers(coord.clone()),
            scheduler.headers(),
        )));
        let notifications = start_notifications(
            &paths,
            &bus,
            &clock,
            &shutdown,
            &manager,
            &imaging,
            &profiles,
            iers.as_ref(),
            &activity,
        )
        .await?;
        let livestack =
            crate::livestack::LivestackService::start(crate::livestack::LivestackDeps {
                bus: bus.clone(),
                imaging: imaging.clone(),
                clock: clock.clone(),
                shutdown: shutdown.clone(),
                options: (&config.livestack).into(),
            })
            .map_err(|error| anyhow::anyhow!("starting the live-stack service: {error}"))?;
        let gnss = crate::gnss::GnssService::start(
            &profiles,
            &bus,
            clock.clone(),
            ferrosky_gnss::ReaderEnv {
                opener: Arc::new(ferrosky_gnss::SystemSerial),
                now: Arc::new(move || base_clock.base_now()),
                options: ferrosky_gnss::ReaderOptions::default(),
            },
            shutdown.clone(),
        );
        let time = Arc::new(crate::timesync::TimeService::new(
            offset_clock,
            Arc::new(crate::timesync::Timedate1::new(
                config.security.allow_host_clock,
            )),
            config.time.min_offset_s,
        ));
        let plugins = crate::plugins::PluginHost::new(crate::plugins::PluginHostDeps {
            data_dir: paths.data.clone(),
            logs_dir: paths.logs.clone(),
            runtime_dir: paths.runtime.clone(),
            instance: instance.name.clone(),
            api_url: format!(
                "{}://127.0.0.1:{}",
                if config.api.tls.is_some() {
                    "https"
                } else {
                    "http"
                },
                instance.port
            ),
            certificate: config.api.tls.as_ref().map(|tls| tls.cert.clone()),
            events: bus.emitter(|e| Event::Plugin(Arc::new(e))),
            jobs: jobs.clone(),
            http: reqwest::Client::builder()
                .user_agent(concat!("Ferrosky/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(10))
                .build()
                .map_err(|error| anyhow::anyhow!("building the plugin HTTP client: {error}"))?,
            catalog: crate::plugins::CatalogSource::configured(
                config.plugins.catalog_url.as_deref(),
                config.plugins.catalog_key.as_deref(),
            ),
            options: crate::plugins::PluginHostOptions {
                frame_slots: config.plugins.frame_slots,
                ..crate::plugins::PluginHostOptions::default()
            },
        });
        // Plugin tokens (T166) must be in place before `start_enabled` launches anything.
        let plugin_tokens = Arc::new(crate::plugins::PluginTokenRegistry::new());
        plugins.set_tokens(plugin_tokens.clone());
        plugins.set_profiles(profiles.clone());
        plugins.set_profile_events(bus.emitter(Event::Profile));
        {
            let equipment = manager.clone();
            plugins.set_cameras(Arc::new(move |kind| {
                equipment.handle(kind)?.as_camera().cloned()
            }));
        }
        {
            let (plugins, mut changes) = (plugins.clone(), profiles.subscribe());
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        () = shutdown.cancelled() => break,
                        changed = changes.changed() => if changed.is_err() { break },
                    }
                    plugins.push_settings().await;
                }
            });
        }
        let installer = crate::setup::InstallerChoice::load();
        let mut mcp_config = config.mcp.clone();
        mcp_config.enabled &= installer.mcp.unwrap_or(true);
        let mcp = crate::mcp::McpSwitch::open(&mcp_config, &paths.data);
        let web = Arc::new(crate::web::WebInterface::open(
            config.api.static_dir.as_deref(),
            installer.web.unwrap_or(false),
            &paths.data,
        ));
        let updates = Arc::new(crate::updates::Updates::open(
            // The main instance updates the program for all of them.
            (!instances.is_child())
                .then(|| {
                    crate::updates::ReleaseSource::configured(
                        config.updates.url.as_deref(),
                        config.updates.key.as_deref(),
                    )
                })
                .flatten(),
            &paths.data,
            service,
            bus.emitter(|()| Event::UpdateChanged),
        ));
        let polar_adjuster = Arc::new(crate::polar_adjuster::PolarAdjusterService::new(
            bus.clone(),
            clock.clone(),
            profiles.clone(),
            jobs.clone(),
            sim_world.clone(),
        ));
        let device_names = {
            let changed = bus.emitter(|()| Event::DeviceNamesChanged);
            let file = paths.device_names.clone();
            tokio::task::spawn_blocking(move || {
                crate::device_names::DeviceNames::open(file, changed)
            })
            .await?
        };
        device_names.follow(shutdown.clone());
        let core = CoreHandle(Arc::new(CoreInner {
            equipment: manager,
            indi,
            profiles,
            framing_uploads: Arc::new(tokio::sync::Semaphore::new(1)),
            survey_proxy: surveys::proxy::Proxy::new(
                &paths
                    .data
                    .parent()
                    .unwrap_or(&paths.data)
                    .join("surveys/cache"),
            ),
            survey_root: paths
                .data
                .parent()
                .unwrap_or(&paths.data)
                .join("surveys/dss2-color"),
            client_data: crate::client_data::ClientDataStore::new(&paths.data),
            platform: crate::platform::PlatformProbes::start(&shutdown),
            device_names,
            usb: crate::usb::UsbInventory::start(
                config.sdk.clone().unwrap_or_default(),
                shutdown.clone(),
                bus.emitter(|()| Event::UsbInventoryChanged),
            ),
            imaging,
            guider,
            polar: crate::polar::PolarService::new(bus.clone(), polar_adjuster.clone()),
            polar_adjuster,
            files,
            raw_decoder,
            catalog,
            iers,
            platesolvers,
            jobs,
            prompts,
            log,
            tokens,
            bus,
            journal,
            activity,
            config,
            paths,
            started_at: clock.now(),
            clock,
            session_id,
            shutdown,
            exit: ExitRequest::default(),
            instance,
            jog_tx,
            sim_enabled,
            practice: practice == Practice::On,
            sim_world,
            step_previews: autofocus_jobs::StepPreviews::default(),
            coord,
            dome_follower: crate::dome_follow::DomeFollower::default(),
            unsafe_watch: parking_lot::Mutex::default(),
            tilt: mount_tilt::TiltService::default(),
            scheduler,
            notifications,
            livestack,
            gnss,
            time,
            started: std::time::Instant::now(),
            peer_mirror,
            plugins,
            plugin_tokens,
            web,
            mcp,
            updates,
            instances,
        }));
        core.0.instances.start(&core);
        core.0.updates.spawn_daily(core.0.shutdown.clone());
        core.spawn_close_on_unsafe(core.0.shutdown.clone());
        core.spawn_tilt_correction();
        core.watch_camera_defaults();
        core.watch_log_level();
        {
            let inner = Arc::downgrade(&core.0);
            core.0.activity.follow(
                activity_events,
                move || {
                    inner
                        .upgrade()
                        .map_or_default(|inner| CoreHandle(inner).metrics())
                },
                core.0.shutdown.clone(),
            );
        }
        if peer_guider {
            // Connecting only starts the mirror; it works while the link is still down.
            let guider = core.0.guider.clone();
            tokio::spawn(async move {
                if let Err(error) = guider
                    .connect(Some(GuiderSource::Peer), CancellationToken::new())
                    .await
                {
                    tracing::warn!(%error, "the peer guider did not connect");
                }
            });
        }

        if let Err(error) = core.0.plugins.start_enabled().await {
            tracing::warn!(%error, "plugins not started");
        }

        for kind in DeviceKind::ALL {
            let sel = settings.devices.get(kind);
            if let Some(id) = &sel.device_id {
                core.0.equipment.select(kind, Some(id.clone()));
                if sel.auto_connect
                    && let Err(e) = core.connect_job(kind, None)
                {
                    tracing::warn!(?kind, error = %e, "auto-connect not started");
                }
            }
        }
        Ok(core)
    }
}

/// Start the notification service on top of the bus and the imaging, safety and site services.
#[allow(clippy::too_many_arguments)] // Wiring of independent services.
async fn start_notifications(
    paths: &Paths,
    bus: &EventBus<Event>,
    clock: &Arc<dyn Clock>,
    shutdown: &CancellationToken,
    manager: &Arc<DeviceManager>,
    imaging: &ImagingService,
    profiles: &Arc<ProfileStore>,
    iers: Option<&Arc<ferrosky_astrometry::IersCache>>,
    activity: &crate::activity::Activity,
) -> anyhow::Result<crate::notifications::NotificationService> {
    use crate::notifications::{NotificationDeps, NotificationOptions, NotificationService};
    let http = reqwest::Client::builder()
        .user_agent(concat!("Ferrosky/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(5))
        // A redirect would turn a POST into a GET and lose the message: report it instead.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| anyhow::anyhow!("building the notification HTTP client: {error}"))?;
    let equipment = manager.clone();
    let safety = Arc::new(move || {
        equipment
            .safety_monitor()
            .filter(|monitor| monitor.is_connected())
            .and_then(|monitor| monitor.state().status)
            .and_then(|status| status.safe)
    });
    let render = imaging.clone();
    let preview = Arc::new(move |id: Uuid| {
        let imaging = render.clone();
        Box::pin(async move {
            let mut params = imaging.default_preview_params();
            params.width = Some(1024);
            imaging.render(id, params).await.ok().map(|r| r.bytes)
        }) as futures::future::BoxFuture<'static, Option<bytes::Bytes>>
    });
    let drain = imaging.clone();
    let flush = Arc::new(move || {
        let imaging = drain.clone();
        Box::pin(async move { imaging.flush().await }) as futures::future::BoxFuture<'static, ()>
    });
    let site_profiles = profiles.clone();
    let site_iers = iers.cloned();
    let sun_altitude = Arc::new(move |at: Timestamp| {
        let site = site_profiles.active().settings.site.clone();
        let site = ferrosky_core::coords::Site {
            latitude: Angle::from_deg(site.latitude_deg),
            longitude: Angle::from_deg(site.longitude_deg),
            elevation_m: site.elevation_m,
        };
        ferrosky_astrometry::night::local_position(
            ferrosky_astrometry::ephem::Body::Sun,
            at,
            &site,
            site_iers.as_deref(),
        )
        .map(|(_, horizontal)| horizontal.alt.deg())
    });
    let names = activity.clone();
    let step = Arc::new(move |id: Uuid| names.step(id));
    let (rig_profiles, rig_devices) = (profiles.clone(), manager.clone());
    let rig = Arc::new(move || {
        let devices = rig_devices
            .summaries()
            .into_iter()
            .filter(|device| device.connected)
            .map(|device| ferrosky_proto::NightDevice {
                kind: device.kind.api_path().to_owned(),
                name: device.name.or(device.device_id).unwrap_or_default(),
            })
            .collect();
        (Some(rig_profiles.active().name.clone()), devices)
    });
    let altitude = target_altitudes(profiles.clone(), iers.cloned());
    NotificationService::start(NotificationDeps {
        data: paths.data.clone(),
        bus: bus.clone(),
        clock: clock.clone(),
        http,
        shutdown: shutdown.clone(),
        safety,
        preview,
        flush,
        sun_altitude,
        step,
        rig,
        altitude,
        images: {
            let imaging = imaging.clone();
            Arc::new(move || imaging.picture_folder().path)
        },
        options: NotificationOptions::default(),
    })
    .await
    .map_err(|error| anyhow::anyhow!("starting the notification service: {error}"))
}

/// Altitudes of a target and of the Moon for the night report. Without a site there are none.
fn target_altitudes(
    profiles: Arc<ProfileStore>,
    iers: Option<Arc<ferrosky_astrometry::IersCache>>,
) -> crate::notifications::AltitudeFn {
    use ferrosky_core::coords::{Epoch, Equatorial, Site};
    Arc::new(move |ra_deg, dec_deg, times| {
        let site = profiles.active().settings.site.clone();
        if site.latitude_deg == 0.0 && site.longitude_deg == 0.0 {
            return None;
        }
        let site = Site {
            latitude: Angle::from_deg(site.latitude_deg),
            longitude: Angle::from_deg(site.longitude_deg),
            elevation_m: site.elevation_m,
        };
        let target = Equatorial {
            ra: Angle::from_deg(ra_deg),
            dec: Angle::from_deg(dec_deg),
            epoch: Epoch::J2000,
        };
        Some(
            times
                .iter()
                .map(|at| {
                    let (sky, _) =
                        ferrosky_astrometry::Astrometry::from_iers(*at, iers.as_deref(), None);
                    let moon = ferrosky_astrometry::night::local_position(
                        ferrosky_astrometry::ephem::Body::Moon,
                        *at,
                        &site,
                        iers.as_deref(),
                    )
                    .map(|(_, horizontal)| horizontal.alt.deg());
                    (sky.to_horizontal(target, &site).alt.deg(), moon)
                })
                .collect(),
        )
    })
}

fn spawn_journal_pump(bus: &EventBus<Event>, journal: Arc<Journal<JournalEntry>>) {
    let mut rx = bus.subscribe();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(s) => {
                    let key = s.event.state_key();
                    journal.push(s.seq, key, s);
                }
                Err(RecvError::Lagged(n)) => {
                    journal.mark_gap(journal.last_seq().saturating_add(n));
                    tracing::warn!(missed = n, "event journal lagged");
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}

impl CoreHandle {
    /// Keep the log at the level of the active profile.
    fn watch_log_level(&self) {
        let log = self.log().clone();
        let mut profile = self.profiles().subscribe();
        let shutdown = self.shutdown_token();
        tokio::spawn(async move {
            let mut last = String::new();
            loop {
                let level = profile.borrow_and_update().settings.app.log_level.clone();
                if level != last {
                    log.follow_profile(&level);
                    last = level;
                }
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    changed = profile.changed() => if changed.is_err() { break },
                }
            }
        });
    }
}

fn spawn_log_pump(log: &LogHandle, bus: &EventBus<Event>, shutdown: &CancellationToken) {
    let mut rx = log.subscribe();
    let bus = bus.clone();
    let stop = shutdown.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                record = rx.recv() => match record {
                    Ok(record) => { bus.emit(Event::Log(Arc::new(record))); }
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                },
            }
        }
    });
}

fn spawn_imaging_state_pump(
    imaging: &ImagingService,
    bus: &EventBus<Event>,
    shutdown: &CancellationToken,
) {
    let mut rx = imaging.state();
    let bus = bus.clone();
    let stop = shutdown.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                r = rx.changed() => {
                    if r.is_err() { break; }
                    bus.emit(Event::ImagingState);
                }
                () = stop.cancelled() => break,
            }
        }
    });
}

/// With `--sim`, slots without a selection get the matching `sim:*` device.
fn seed_sim_selection(profiles: &ProfileStore) {
    let id = profiles.active().id;
    let r = profiles.update_settings(id, |s| {
        let d = &mut s.devices;
        for (slot, dev_id) in [
            (&mut d.camera, sim_ids::CAMERA_ID),
            (&mut d.guide_camera, sim_ids::GUIDE_CAMERA_ID),
            (&mut d.mount, sim_ids::MOUNT_ID),
            (&mut d.focuser, sim_ids::FOCUSER_ID),
            (&mut d.filter_wheel, sim_ids::FILTER_WHEEL_ID),
            (&mut d.rotator, sim_ids::ROTATOR_ID),
            (&mut d.dome, sim_ids::DOME_ID),
            (&mut d.flat_device, sim_ids::FLAT_DEVICE_ID),
            (&mut d.switch, sim_ids::SWITCH_ID),
            (&mut d.weather, sim_ids::WEATHER_ID),
            (&mut d.safety_monitor, sim_ids::SAFETY_MONITOR_ID),
        ] {
            if slot.device_id.is_none() {
                slot.device_id = Some(dev_id.to_owned());
            }
        }
    });
    if let Err(e) = r {
        tracing::warn!(error = %e, "could not seed simulator selection");
    }
}

/// Empty every slot with a simulated device after practising.
fn drop_sim_devices(profiles: &ProfileStore) {
    for profile in profiles.list() {
        let result = profiles.update_settings(profile.id, |settings| {
            let d = &mut settings.devices;
            for slot in [
                &mut d.camera,
                &mut d.guide_camera,
                &mut d.mount,
                &mut d.focuser,
                &mut d.filter_wheel,
                &mut d.rotator,
                &mut d.dome,
                &mut d.flat_device,
                &mut d.switch,
                &mut d.weather,
                &mut d.safety_monitor,
            ] {
                if slot
                    .device_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("sim:"))
                {
                    slot.device_id = None;
                }
            }
        });
        if let Err(error) = result {
            tracing::warn!(%error, "could not remove the simulated devices");
        }
    }
}

/// New profiles started with the simulated camera until 0.2.50. Without the simulator it only
/// shows an error, so the slot becomes empty.
fn drop_sim_camera(profiles: &ProfileStore) {
    for profile in profiles.list().iter().filter_map(|p| profiles.get(p.id)) {
        let camera = profile.settings.devices.camera.device_id.as_deref();
        if camera != Some(sim_ids::CAMERA_ID) {
            continue;
        }
        let result = profiles.update_settings(profile.id, |settings| {
            settings.devices.camera.device_id = None;
        });
        if let Err(error) = result {
            tracing::warn!(%error, "could not remove the simulated camera");
        }
    }
}

/// A follower mirrors the leader's mount (`mount = "peer"`) or opens its own mount read-only
/// (`mount = "readOnly"`), and mirrors the leader's guider unless it has a guide camera of its
/// own. Only empty and simulator slots are replaced. Returns whether the guider source is
/// `peer`.
pub(crate) fn seed_follower_selection(
    profiles: &ProfileStore,
    mount: ferrosky_coord::config::FollowerMount,
) -> bool {
    use ferrosky_coord::config::FollowerMount;
    let id = profiles.active().id;
    let mut peer_guider = false;
    let result = profiles.update_settings(id, |settings| {
        match mount {
            FollowerMount::Peer => {
                let slot = &mut settings.devices.mount;
                if slot
                    .device_id
                    .as_deref()
                    .is_none_or(|device| device == sim_ids::MOUNT_ID)
                {
                    slot.device_id = Some(ferrosky_dev_peer::MOUNT_ID.to_owned());
                    slot.auto_connect = true;
                }
            }
            FollowerMount::ReadOnly => settings.devices.mount.read_only = true,
        }
        let own_guide_camera = settings
            .devices
            .guide_camera
            .device_id
            .as_deref()
            .is_some_and(|device| device != sim_ids::GUIDE_CAMERA_ID);
        if !own_guide_camera
            && matches!(
                settings.guiding.source,
                GuidingSource::Internal | GuidingSource::Simulator
            )
        {
            settings.guiding.source = GuidingSource::Peer;
        }
        peer_guider = settings.guiding.source == GuidingSource::Peer;
    });
    if let Err(error) = result {
        tracing::warn!(%error, "could not seed the follower's device selection");
    }
    peer_guider
}

fn axis_index(a: MountAxis) -> usize {
    usize::from(a == MountAxis::Secondary)
}

fn axis_of(i: usize) -> MountAxis {
    if i == 0 {
        MountAxis::Primary
    } else {
        MountAxis::Secondary
    }
}

/// Serialises jog commands and enforces the deadman: an axis that is not refreshed within
/// `deadman` is stopped.
async fn jog_actor(
    manager: Arc<DeviceManager>,
    mut rx: mpsc::UnboundedReceiver<JogCmd>,
    stop: CancellationToken,
    deadman: Duration,
) {
    let mut deadline: [Option<Instant>; 2] = [None, None];
    loop {
        let next = deadline.iter().flatten().min().copied();
        tokio::select! {
            cmd = rx.recv() => {
                let Some(cmd) = cmd else { break };
                let i = axis_index(cmd.axis);
                let Some(mount) = manager.mount() else {
                    deadline[i] = None;
                    continue;
                };
                match mount.move_axis(cmd.axis, cmd.rate_deg_s).await {
                    Ok(()) => {
                        deadline[i] = (cmd.rate_deg_s != 0.0).then(|| Instant::now() + deadman);
                    }
                    Err(e) => {
                        deadline[i] = None;
                        tracing::warn!(error = %e, "mount jog failed");
                    }
                }
            }
            () = async {
                match next {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            } => {
                let now = Instant::now();
                for (i, d) in deadline.iter_mut().enumerate() {
                    if d.is_some_and(|t| t <= now) {
                        *d = None;
                        if let Some(m) = manager.mount()
                            && let Err(e) = m.move_axis(axis_of(i), 0.0).await
                        {
                            tracing::warn!(error = %e, "jog deadman stop failed");
                        }
                    }
                }
            }
            () = stop.cancelled() => break,
        }
    }
    // Leave nothing moving.
    if let Some(m) = manager.mount() {
        for (i, d) in deadline.iter().enumerate() {
            if d.is_some() {
                let _ = m.move_axis(axis_of(i), 0.0).await;
            }
        }
    }
}

impl CoreHandle {
    /// Schedule a cancellable guider operation in the shared job manager.
    pub fn guider_job<Fut>(
        &self,
        kind: &'static str,
        run: impl FnOnce(GuiderService, CancellationToken) -> Fut + Send + 'static,
    ) -> Result<JobSnapshot, JobError>
    where
        Fut: Future<Output = Result<Value, GuiderError>> + Send + 'static,
    {
        // The peer guider mirrors the leader's: only connecting is allowed.
        if kind != "guider.connect" && self.0.guider.source() == Some(GuiderSource::Peer) {
            return Err(JobError::PeerReadOnly {
                leader: self.leader_name(),
                connect: false,
            });
        }
        self.run_job(
            kind,
            vec![ResourceId("guider")],
            Preemption::Never,
            move |core, ctx| async move {
                let work = run(core.guider().clone(), ctx.token.clone());
                tokio::pin!(work);
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                let result = loop {
                    tokio::select! {
                        biased;
                        result = &mut work => break result,
                        _ = tick.tick() => {
                            if let Some(activity) = core.guider().activity() {
                                ctx.progress(None, Some(&activity));
                            }
                        }
                    }
                };
                dev(result.map_err(|error| guider_error(&error)))
            },
        )
    }
    /// Loaded object catalogue.
    #[must_use]
    pub fn catalog(&self) -> &ferrosky_catalog::Catalog {
        &self.0.catalog
    }

    /// Configured filesystem roots.
    #[must_use]
    pub fn files(&self) -> &ferrosky_files::FileBrowser {
        &self.0.files
    }

    /// The LibRaw decoder, when the configured or system library could be loaded.
    #[must_use]
    pub fn raw_decoder(&self) -> Option<&ferrosky_raw::RawDecoder> {
        self.0.raw_decoder.as_ref()
    }

    /// Loaded IERS table, if configured.
    #[must_use]
    pub fn iers(&self) -> Option<&Arc<ferrosky_astrometry::IersCache>> {
        self.0.iers.as_ref()
    }
    /// Returns cached INDI property vectors, optionally filtered by device.
    pub async fn indi_properties(
        &self,
        device: Option<&str>,
    ) -> ferrosky_core::error::DeviceResult<Vec<ferrosky_proto::IndiVectorDto>> {
        let store = self.0.indi.properties(device).await?;
        Ok(store.iter().map(crate::indi::vector).collect())
    }

    pub(crate) async fn stop_indi(&self) {
        self.0.indi.shutdown().await;
    }
    /// Per-instance storage for application preferences.
    #[must_use]
    pub fn client_data(&self) -> &crate::client_data::ClientDataStore {
        &self.0.client_data
    }

    /// The latest system metrics, with the room left for images. Looks at the disk, so call it
    /// where blocking is allowed.
    #[must_use]
    pub fn metrics(&self) -> ferrosky_proto::platform::SystemMetricsDto {
        self.platform().metrics(&self.imaging().picture_folder())
    }

    /// Cached metrics and serial interfaces for this daemon host.
    #[must_use]
    pub fn platform(&self) -> &crate::platform::PlatformProbes {
        &self.0.platform
    }

    /// Read the latest attached USB devices and their installed driver candidates.
    #[must_use]
    pub fn usb_devices(&self) -> Vec<ferrosky_proto::usb::UsbDeviceDto> {
        self.0.usb.devices()
    }

    /// The names the user gave to devices of this computer.
    #[must_use]
    pub fn device_names(&self) -> &crate::device_names::DeviceNames {
        &self.0.device_names
    }

    /// Device manager.
    #[must_use]
    pub fn equipment(&self) -> &Arc<DeviceManager> {
        &self.0.equipment
    }
    /// Profile store.
    #[must_use]
    pub fn profiles(&self) -> &Arc<ProfileStore> {
        &self.0.profiles
    }
    /// Imaging service.
    #[must_use]
    pub fn imaging(&self) -> &ImagingService {
        &self.0.imaging
    }
    /// Guider service.
    #[must_use]
    pub fn guider(&self) -> &crate::guider::GuiderService {
        &self.0.guider
    }

    /// The settings document of a profile as clients see it: with the sections of the installed
    /// plugins under `plugins`, and every secret replaced by its `{"set": bool}` status.
    #[must_use]
    pub fn settings_document(&self, profile: &ferrosky_profile::Profile) -> serde_json::Value {
        let mut value = serde_json::to_value(&profile.settings).unwrap_or_default();
        ferrosky_profile::secret::redact(&mut value);
        if let Some(plugins) = self.0.plugins.settings_document(profile)
            && let Some(document) = value.as_object_mut()
        {
            document.insert(ferrosky_profile::PLUGINS_KEY.to_owned(), plugins);
        }
        value
    }

    /// The plugin host (P1).
    #[must_use]
    pub fn plugins(&self) -> &crate::plugins::PluginHost {
        &self.0.plugins
    }

    /// The switch of the MCP server.
    #[must_use]
    pub fn mcp(&self) -> &crate::mcp::McpSwitch {
        &self.0.mcp
    }

    /// New versions of Ferrosky.
    #[must_use]
    pub fn updates(&self) -> &Arc<crate::updates::Updates> {
        &self.0.updates
    }

    /// The switch of the optional web interface.
    #[must_use]
    pub fn web(&self) -> &Arc<crate::web::WebInterface> {
        &self.0.web
    }

    /// The ephemeral plugin tokens (P1, T166); the API checks them before the token store.
    #[must_use]
    pub fn plugin_tokens(&self) -> &Arc<crate::plugins::PluginTokenRegistry> {
        &self.0.plugin_tokens
    }

    /// Job manager.
    #[must_use]
    pub fn jobs(&self) -> &JobManager {
        &self.0.jobs
    }
    /// Prompt service.
    #[must_use]
    pub fn prompts(&self) -> &PromptService {
        &self.0.prompts
    }
    /// Log handle.
    #[must_use]
    pub fn log(&self) -> &LogHandle {
        &self.0.log
    }
    /// Token registry.
    #[must_use]
    pub fn tokens(&self) -> &Arc<TokenStore> {
        &self.0.tokens
    }
    /// The event bus. Emit [`Event::Profile`] here when changing profiles.
    #[must_use]
    pub fn bus(&self) -> &EventBus<Event> {
        &self.0.bus
    }
    /// Journal of stamped events for `resumeAfter` replay (filled by a pump task from the bus,
    /// so it may trail `bus().emit` by a scheduling tick).
    #[must_use]
    pub fn journal(&self) -> &Journal<JournalEntry> {
        &self.0.journal
    }
    /// The log of everything the daemon did (`<logs>/activity.<date>.log`).
    #[must_use]
    pub fn activity(&self) -> &crate::activity::Activity {
        &self.0.activity
    }
    /// Daemon configuration.
    #[must_use]
    pub fn config(&self) -> &DaemonConfig {
        &self.0.config
    }
    /// Instance paths.
    #[must_use]
    pub fn paths(&self) -> &Paths {
        &self.0.paths
    }
    /// Time source.
    #[must_use]
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.0.clock
    }
    /// Seconds since the core started, immune to clock adjustments.
    #[must_use]
    pub fn uptime_s(&self) -> f64 {
        self.0.started.elapsed().as_secs_f64()
    }
    /// The GNSS service.
    #[must_use]
    pub fn gnss(&self) -> &crate::gnss::GnssService {
        &self.0.gnss
    }
    /// The time sync service.
    #[must_use]
    pub fn time(&self) -> &crate::timesync::TimeService {
        &self.0.time
    }
    /// When the core started.
    #[must_use]
    pub fn started_at(&self) -> Timestamp {
        self.0.started_at
    }
    /// Identity of this daemon run (changes on restart).
    #[must_use]
    pub fn session_id(&self) -> Uuid {
        self.0.session_id
    }
    /// The simulated world, for tests that compare with the truth.
    #[doc(hidden)]
    #[must_use]
    pub fn sim_world(&self) -> Option<&Arc<ferrosky_dev_sim::SimWorld>> {
        self.0.sim_world.as_ref()
    }
    /// The follower that keeps the dome slit in front of the telescope.
    #[must_use]
    pub fn dome_follower(&self) -> &crate::dome_follow::DomeFollower {
        &self.0.dome_follower
    }
    /// Cancelled when the daemon must stop; the API server shuts down on it.
    #[must_use]
    pub fn shutdown_token(&self) -> CancellationToken {
        self.0.shutdown.clone()
    }
    /// Ask the daemon to stop (what `POST /system/shutdown` does); [`crate::run`] then performs
    /// the phased shutdown.
    pub fn request_shutdown(&self) {
        self.0.exit.request(RunExit::Stop);
        self.0.shutdown.cancel();
    }

    /// Requests a fresh daemon run once the current instance has shut down.
    pub fn request_restart(&self) -> DeviceResult<()> {
        if !self.0.exit.request(RunExit::Restart) {
            return Err(
                DeviceError::new(ErrorKind::Conflict, "daemon shutdown already requested")
                    .with_reason("daemon-shutting-down"),
            );
        }
        self.0.shutdown.cancel();
        Ok(())
    }
    pub(crate) fn downgrade(&self) -> WeakCore {
        WeakCore(Arc::downgrade(&self.0))
    }

    /// Whether the configuration permits to shut down and restart this computer.
    #[must_use]
    pub fn host_power_allowed(&self) -> bool {
        self.config().security.allow_host_power.unwrap_or(false)
    }

    /// The instances on this computer.
    #[must_use]
    pub fn instances(&self) -> &crate::instances::Instances {
        &self.0.instances
    }

    /// How long the token of a device stays valid.
    #[must_use]
    pub fn device_token_expiry(&self) -> Option<Duration> {
        let days = self.0.config.security.paired_token_expiry_days?;
        (days > 0).then(|| Duration::from_hours(24 * u64::from(days)))
    }

    /// Instance identity.
    #[must_use]
    pub fn instance(&self) -> &InstanceIdentity {
        &self.0.instance
    }
    /// The night scheduler (S1).
    #[must_use]
    pub fn scheduler(&self) -> &Arc<crate::scheduler::SchedulerService> {
        &self.0.scheduler
    }

    /// Notification channels, rules, deliveries and session reports.
    #[must_use]
    pub fn notifications(&self) -> &crate::notifications::NotificationService {
        &self.0.notifications
    }

    /// The live-stacking service (sessions, stacks, masters).
    #[must_use]
    pub fn livestack(&self) -> &crate::livestack::LivestackService {
        &self.0.livestack
    }

    /// The dual-rig coordination service (inert without `[peers]`).
    #[must_use]
    pub fn coord(&self) -> &crate::coord::CoordService {
        &self.0.coord
    }

    /// Role of this instance in a dual-rig group (`standalone` without `[peers]`).
    #[must_use]
    pub fn role(&self) -> ferrosky_proto::InstanceRole {
        self.0.config.role()
    }
    /// Whether the simulator provider is registered.
    #[must_use]
    pub fn sim_enabled(&self) -> bool {
        self.0.sim_enabled
    }
    /// Whether a client switched the simulated devices on.
    #[must_use]
    pub fn practising(&self) -> bool {
        self.0.practice
    }
    /// Switch the simulated devices on or off and restart the daemon.
    ///
    /// # Errors
    /// A sequence runs, the choice cannot be saved, or the daemon stops already.
    pub fn set_practice(&self, on: bool) -> DeviceResult<()> {
        if self.jobs().holder(&ResourceId("sequencer")).is_some() {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "a sequence is running; stop it first",
            )
            .with_reason("practice-sequence-running"));
        }
        practice::write(&self.0.paths.data, on).map_err(|error| {
            DeviceError::new(
                ErrorKind::Internal,
                format!("could not save the choice: {error}"),
            )
            .with_reason("practice-not-saved")
        })?;
        self.request_restart()
    }
    /// Publish a profile change.
    pub fn emit_profile(&self, e: ProfileEvent) {
        self.0.bus.emit(Event::Profile(e));
    }

    /// Publish a sequence run transition.
    pub fn emit_sequence_state(&self, status: ferrosky_sequencer::runtime::RunStatus) {
        self.0.bus.emit(Event::SequenceState(status));
    }

    /// Publish that another sequence was loaded or the loaded one was edited.
    pub fn emit_sequence_changed(&self, structure_revision: String) {
        self.0
            .bus
            .emit(Event::SequenceChanged { structure_revision });
    }

    /// Publish an execution status for one sequence node.
    pub fn emit_sequence_node(&self, id: Uuid, state: ferrosky_sequencer::runtime::NodeState) {
        self.0.bus.emit(Event::SequenceNode { id, state });
    }

    /// Say that a running sequence needs attention.
    pub fn warn_sequence(&self, kind: ferrosky_proto::SequenceWarningKind, message: String) {
        tracing::warn!(kind = kind.as_str(), "{message}");
        self.0.bus.emit(Event::SequenceWarning(Arc::new(
            ferrosky_proto::SequenceWarningEvent { kind, message },
        )));
    }

    /// Free space for pictures (bytes), `None` when the system does not tell.
    pub async fn picture_space(&self) -> Option<u64> {
        let imaging = self.imaging().clone();
        tokio::task::spawn_blocking(move || {
            let folder = imaging.picture_folder().path;
            // The folder appears with the first picture.
            let existing = folder.ancestors().find(|path| path.exists())?;
            Some(crate::guider::free_bytes(existing)).filter(|free| *free != u64::MAX)
        })
        .await
        .ok()
        .flatten()
    }

    /// Publish an autofocus measurement.
    pub fn emit_autofocus_point(&self, event: ferrosky_autofocus::run::FocusPointEvent) {
        self.0.bus.emit(Event::AutofocusPoint(event));
    }

    /// Publish a calculated autofocus optimum.
    pub fn emit_autofocus_fit(&self, event: ferrosky_autofocus::run::FocusFitEvent) {
        self.0.bus.emit(Event::AutofocusFit(event));
    }

    /// Publish a measured flat exposure.
    pub fn emit_flat_frame(&self, event: ferrosky_proto::FlatFrameEvent) {
        self.0.bus.emit(Event::FlatFrame(Arc::new(event)));
    }

    pub(crate) fn run_job<Fut>(
        &self,
        kind: &'static str,
        resources: Vec<ResourceId>,
        preemption: Preemption,
        f: impl FnOnce(CoreHandle, JobCtx) -> Fut + Send + 'static,
    ) -> Result<JobSnapshot, JobError>
    where
        Fut: Future<Output = JobResult> + Send + 'static,
    {
        let core = self.clone();
        self.0.jobs.spawn_matching(
            JobSpec {
                kind,
                resources,
                preempt: !matches!(preemption, Preemption::Never),
            },
            matches!(preemption, Preemption::SameKind).then_some(kind),
            move |ctx| async move {
                match f(core, ctx).await {
                    Ok(v) => JobOutcome::Succeeded(v),
                    Err(o) => o,
                }
            },
        )
    }

    /// Persist `devices.<kind>.deviceId` in the profile that initiated the connection.
    fn remember_selection(&self, profile_id: Uuid, kind: DeviceKind, device_id: &str) {
        let Some(profile) = self.0.profiles.get(profile_id) else {
            return;
        };
        if profile.settings.devices.get(kind).device_id.as_deref() == Some(device_id) {
            return;
        }
        let patch = json!({ "devices": { slot_name(kind): { "deviceId": device_id } } });
        match self.0.profiles.patch_settings(profile_id, &patch, None) {
            Ok((_, pointers)) if !pointers.is_empty() => {
                self.emit_profile(ProfileEvent::SettingsChanged {
                    id: profile_id,
                    pointers,
                });
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(?kind, error = %e, "could not store device selection"),
        }
    }

    /// Take the filters of a wheel that was just connected into a profile without any, as
    /// N.I.N.A. does. The planner and the sequence know only the filters of the profile.
    pub(crate) fn adopt_filters(&self, profile_id: Uuid, kind: DeviceKind) {
        if kind != DeviceKind::FilterWheel {
            return;
        }
        let (Some(profile), Some(wheel)) = (
            self.0.profiles.get(profile_id),
            self.0.equipment.filter_wheel(),
        ) else {
            return;
        };
        // The manual wheel has its names from the profile, and the simulated filters are not
        // those of the person.
        let id = &wheel.descriptor().id;
        if !profile.settings.filters.is_empty()
            || id.starts_with("manual:")
            || id.starts_with("sim:")
        {
            return;
        }
        let Some(caps) = wheel.state().capabilities else {
            return;
        };
        let filters = wheel_filters(&caps);
        if filters.is_empty() {
            return;
        }
        let patch = json!({ "filters": filters });
        match self.0.profiles.patch_settings(profile_id, &patch, None) {
            Ok((_, pointers)) => self.emit_profile(ProfileEvent::SettingsChanged {
                id: profile_id,
                pointers,
            }),
            Err(error) => tracing::warn!(%error, "could not store the filters of the wheel"),
        }
    }

    /// Connect a device (the selected one when `device_id` is `None`). Job `device.connect`;
    /// on success the id is written to `settings.devices.<kind>.deviceId`.
    pub fn connect_job(
        &self,
        kind: DeviceKind,
        device_id: Option<String>,
    ) -> Result<JobSnapshot, JobError> {
        let profile = self.0.profiles.active();
        let device_id = device_id.or_else(|| self.0.equipment.selected(kind));
        let read_only = profile.settings.devices.get(kind).read_only;
        if kind == DeviceKind::Mount
            && self.0.coord.role() == InstanceRole::Follower
            && device_id.as_deref().is_some_and(|id| {
                let backend = id.split_once(':').map_or("", |(backend, _)| backend);
                !(backend == ferrosky_dev_peer::BACKEND
                    || read_only && matches!(backend, "alpaca" | "indi"))
            })
        {
            // A follower never moves the mount: only the mirror or a read-only mount.
            return Err(JobError::PeerReadOnly {
                leader: self.leader_name(),
                connect: true,
            });
        }
        self.0.equipment.set_read_only(kind, read_only);
        self.run_job(
            "device.connect",
            vec![ResourceId(slot_name(kind))],
            Preemption::Never,
            move |core, ctx| async move {
                let device_id = device_id.as_deref().ok_or_else(|| {
                    failed(ErrorKind::InvalidArgument, "no device selected")
                        .with_reason("no-device-selected", [])
                })?;
                let h = dev(core
                    .0
                    .equipment
                    .connect(kind, Some(device_id), &ctx.token)
                    .await)?;
                let d = h.descriptor();
                core.remember_selection(profile.id, kind, &d.id);
                if kind == DeviceKind::Mount {
                    core.prepare_mount().await;
                }
                core.prepare_camera(kind).await;
                core.adopt_filters(profile.id, kind);
                Ok(json!({ "kind": kind.api_path(), "deviceId": d.id, "name": d.name }))
            },
        )
    }

    /// Run a cancellable equipment operation while reserving the equipment slot.
    pub fn equipment_motion_job<Fut>(
        &self,
        kind: DeviceKind,
        operation: &'static str,
        run: impl FnOnce(CancellationToken) -> Fut + Send + 'static,
    ) -> Result<JobSnapshot, JobError>
    where
        Fut: Future<Output = DeviceResult<()>> + Send + 'static,
    {
        self.run_job(
            operation,
            vec![ResourceId(slot_name(kind))],
            Preemption::Never,
            move |_, ctx| async move {
                dev(run(ctx.token).await)?;
                Ok(Value::Null)
            },
        )
    }

    /// Apply the local device's native setup dialog as an equipment job.
    pub fn setup_dialog_job(&self, kind: DeviceKind, id: String) -> Result<JobSnapshot, JobError> {
        let equipment = self.0.equipment.clone();
        self.equipment_motion_job(kind, "device.setup-dialog", move |token| async move {
            equipment.setup_dialog(kind, &id, &token).await
        })
    }

    /// Capture `count` frames. Job `camera.capture`; result `{"imageId"}` for one frame,
    /// `{"imageIds":[..]}` for more. Claims the camera (and the filter wheel when `req.filter`
    /// is set).
    pub fn capture_job(
        &self,
        req: CaptureRequest,
        count: u32,
        preempt: bool,
    ) -> Result<JobSnapshot, JobError> {
        self.capture_with_dither(req, count, preempt, true)
    }

    /// Capture a sequence batch. The tree's triggers own dithering between instructions.
    ///
    /// # Errors
    /// A needed resource is busy or daemon shutdown has started.
    pub fn sequence_capture_job(
        &self,
        req: CaptureRequest,
        count: u32,
    ) -> Result<JobSnapshot, JobError> {
        let mut req = req;
        req.coordinated = true;
        self.capture_with_dither(req, count, false, false)
    }

    /// With `followTarget`, light frames of a follower's sequence carry the shared target (the
    /// leader's OBJECT, RA and DEC) instead of the target the follower's own sequence names.
    fn apply_shared_target(&self, req: &mut CaptureRequest) {
        if !req.coordinated
            || req.image_type != ferrosky_core::meta::ImageType::Light
            || self.0.coord.role() != InstanceRole::Follower
        {
            return;
        }
        let snapshot = self.0.coord.snapshot();
        if !snapshot
            .policies
            .as_ref()
            .is_some_and(|policies| policies.follow_target)
        {
            return;
        }
        if let Some(target) = snapshot.shared_target {
            req.target_name = target.name;
            req.target_coordinates = Some(Equatorial {
                ra: Angle::from_deg(target.ra_deg),
                dec: Angle::from_deg(target.dec_deg),
                epoch: Epoch::J2000,
            });
        }
    }

    fn capture_with_dither(
        &self,
        mut req: CaptureRequest,
        count: u32,
        preempt: bool,
        use_profile_dither: bool,
    ) -> Result<JobSnapshot, JobError> {
        self.apply_shared_target(&mut req);
        let mut resources = vec![ResourceId(match req.camera {
            CameraSlot::Camera => "camera",
            CameraSlot::GuideCamera => "guideCamera",
        })];
        if req.filter.is_some() {
            resources.push(ResourceId("filterWheel"));
        }
        let dither_every = self
            .profiles()
            .active()
            .settings
            .guiding
            .dither
            .every_n_exposures;
        let dither = use_profile_dither
            && req.camera == CameraSlot::Camera
            && req.image_type == ferrosky_core::meta::ImageType::Light
            && dither_every != 0
            && count > dither_every
            && self.guider().status().state == GuiderState::Guiding;
        if dither {
            resources.push(ResourceId("guider"));
        }
        self.run_job(
            "camera.capture",
            resources,
            if preempt {
                Preemption::Any
            } else {
                Preemption::Never
            },
            move |core, ctx| async move {
                req.job_id = Some(ctx.id);
                let r = core
                    .0
                    .imaging
                    .capture_between(
                        req,
                        count,
                        |_, _| {},
                        |p| ctx.progress(Some(p.fraction), Some(p.stage.message())),
                        |completed| {
                            dither_between_exposures(
                                core.guider(),
                                dither && completed.is_multiple_of(dither_every),
                                &ctx.token,
                            )
                        },
                        &ctx.token,
                    )
                    .await;
                match r {
                    Ok(ids) if count == 1 && ids.len() == 1 => Ok(json!({ "imageId": ids[0] })),
                    Ok(ids) => Ok(json!({ "imageIds": ids })),
                    Err(error) => {
                        let mut outcome = failed(error.kind(), error.to_string());
                        if let JobOutcome::Failed { extra, .. } = &mut outcome
                            && let Some(camera_id) = error.recoverable_camera_id()
                        {
                            extra.insert(
                                "cameraExposureFailure".into(),
                                json!({ "deviceId": camera_id }),
                            );
                        }
                        Err(outcome)
                    }
                }
            },
        )
    }

    /// Start a continuous preview job and reserve its camera until cancellation.
    pub fn live_view_job(&self, request: CaptureRequest) -> Result<JobSnapshot, JobError> {
        let camera = match request.camera {
            CameraSlot::Camera => "camera",
            CameraSlot::GuideCamera => "guideCamera",
        };
        self.run_job(
            "camera.live-view",
            vec![ResourceId(camera)],
            Preemption::Never,
            move |core, ctx| async move {
                core.0
                    .imaging
                    .live_view(request, ctx.id, &ctx.token)
                    .await
                    .map_err(|error| failed(error.kind(), error.to_string()))?;
                Ok(Value::Null)
            },
        )
    }

    fn plate_solve_input(&self, image_id: Uuid) -> Result<PlateSolveInput, PlateSolveError> {
        let solver = self.platesolver().ok_or(PlateSolveError::Disabled)?;
        let image = self
            .0
            .imaging
            .catalog()
            .get(image_id)
            .ok_or(PlateSolveError::ImageNotFound(image_id))?;
        let file = image
            .file
            .as_ref()
            .filter(|file| {
                file.format == FileFormat::Fits
                    && file
                        .path
                        .extension()
                        .is_some_and(|extension| extension == "fits")
            })
            .ok_or(PlateSolveError::NoSavedFits(image_id))?;
        Ok(PlateSolveInput {
            solver,
            path: file.path.clone(),
        })
    }

    /// Solve an existing FITS capture with the configured local solvers.
    pub async fn solve(
        &self,
        image_id: Uuid,
        options: &SolveOptions,
        cancellation: &CancellationToken,
    ) -> Result<Solution, PlateSolveError> {
        let PlateSolveInput { solver, path, .. } = self.plate_solve_input(image_id)?;
        let path = std::path::absolute(path).map_err(|source| SolveError::Io {
            stage: "resolving the saved FITS path",
            source,
        })?;
        Ok(solver.solve(&path, options, cancellation).await?)
    }

    /// Solve a catalog image as a cancellable `platesolve.solve` job.
    pub fn plate_solve_job(&self, image_id: Uuid) -> Result<JobSnapshot, PlateSolveError> {
        self.plate_solve_with(image_id, None)
    }

    /// Configured providers available for manual plate solves.
    #[must_use]
    pub fn plate_solvers(&self) -> Vec<PlateSolver> {
        self.0
            .platesolvers
            .providers()
            .into_iter()
            .map(observatory_jobs::provider)
            .collect()
    }

    /// Solve an image automatically or restrict the job to a single provider.
    pub fn plate_solve_with(
        &self,
        image_id: Uuid,
        requested: Option<PlateSolver>,
    ) -> Result<JobSnapshot, PlateSolveError> {
        let chain = self.platesolver().ok_or(PlateSolveError::Disabled)?;
        let provider = requested
            .map(|selected| {
                chain
                    .providers()
                    .find(|backend| observatory_jobs::provider(*backend) == selected)
                    .ok_or(PlateSolveError::Disabled)
            })
            .transpose()?;
        let image = self
            .0
            .imaging
            .catalog()
            .get(image_id)
            .ok_or(PlateSolveError::ImageNotFound(image_id))?;
        let saved_fits = self.plate_solve_input(image_id).is_ok();
        let mut options = observatory_jobs::solve_options(&image.meta, image.height);
        options.provider = provider;
        Ok(self.run_job(
            "platesolve.solve",
            vec![ResourceId("platesolve")],
            Preemption::Never,
            move |core, ctx| async move {
                ctx.progress(None, Some("Solving image"));
                let solution = if saved_fits {
                    core.solve_saved(image_id, &options, &ctx).await
                } else {
                    let image = core
                        .imaging()
                        .frame(image_id)
                        .await
                        .map_err(|error| failed(error.kind(), error.to_string()))?;
                    core.solve_frame_with_options(
                        image.frame.clone(),
                        image.meta.clone(),
                        Some(image_id),
                        &options,
                        (ctx.id, &ctx.token),
                    )
                    .await
                };
                let solution = solution.map_err(PlateSolveError::into_job_outcome)?;
                observatory_jobs::solution_value(&solution, Some(image_id))
            },
        )?)
    }

    fn camera_of(&self, kind: DeviceKind) -> Result<CameraHandle, JobOutcome> {
        match kind {
            DeviceKind::Camera => self.0.equipment.camera(),
            DeviceKind::GuideCamera => self.0.equipment.guide_camera(),
            _ => {
                return Err(failed(
                    ErrorKind::InvalidArgument,
                    format!("{} is not a camera", kind.api_path()),
                ));
            }
        }
        .ok_or_else(|| not_connected(kind.api_path()))
    }

    /// Ramp the camera to `target_c` with the cooler on. Job `camera.cooling`. Claims the
    /// cooler for the whole ramp; the camera stays free for exposures. A ramp that is running
    /// ends, so a person can change their mind at any time.
    pub fn cooling_job(
        &self,
        kind: DeviceKind,
        target_c: f64,
        duration: Duration,
    ) -> Result<JobSnapshot, JobError> {
        self.run_job(
            "camera.cooling",
            vec![ResourceId(cooler_name(kind))],
            Preemption::Any,
            move |core, ctx| async move {
                let cam = core.camera_of(kind)?;
                dev(cam.cool(target_c, duration, &ctx.token).await)?;
                Ok(json!({}))
            },
        )
    }

    /// Ramp the camera to ambient, then switch the cooler off. Job `camera.warming`. Like
    /// [`Self::cooling_job`] it takes over from a running ramp.
    pub fn warming_job(
        &self,
        kind: DeviceKind,
        duration: Duration,
    ) -> Result<JobSnapshot, JobError> {
        self.run_job(
            "camera.warming",
            vec![ResourceId(cooler_name(kind))],
            Preemption::Any,
            move |core, ctx| async move {
                let cam = core.camera_of(kind)?;
                let current = cam
                    .state()
                    .status
                    .and_then(|s| s.temperature_c)
                    .unwrap_or(20.0);
                dev(cam.warm(current.max(0.0), duration, &ctx.token).await)?;
                Ok(json!({}))
            },
        )
    }

    fn mount_job<Fut>(
        &self,
        kind: &'static str,
        preemption: Preemption,
        f: impl FnOnce(MountHandle, JobCtx) -> Fut + Send + 'static,
    ) -> Result<JobSnapshot, JobError>
    where
        Fut: Future<Output = JobResult> + Send + 'static,
    {
        self.mount_writable()?;
        self.run_job(
            kind,
            vec![ResourceId("mount")],
            preemption,
            move |core, ctx| async move {
                let m = core
                    .0
                    .equipment
                    .mount()
                    .ok_or_else(|| not_connected("mount"))?;
                f(m, ctx).await
            },
        )
    }

    /// Whether the mount may be moved by this instance. A mirrored `peer:mount` and a mount
    /// opened read-only refuse every write; every mount-moving entry (jobs and jog) calls this
    /// first so the caller gets `409 peer-read-only` before anything starts. The mount actor
    /// refuses the same writes again for every other path.
    ///
    /// # Errors
    /// [`JobError::PeerReadOnly`] when the connected mount is read-only.
    pub fn mount_writable(&self) -> Result<(), JobError> {
        let read_only = self
            .0
            .equipment
            .mount()
            .is_some_and(|mount| mount.descriptor().read_only);
        if read_only {
            Err(JobError::PeerReadOnly {
                leader: self.leader_name(),
                connect: false,
            })
        } else {
            Ok(())
        }
    }

    /// Instance name of the group leader as a follower knows it.
    fn leader_name(&self) -> Option<String> {
        self.0
            .peer_mirror
            .as_ref()
            .map(|mirror| mirror.leader())
            .filter(|name| !name.is_empty())
    }

    /// Slew; a new slew preempts the running slew job. Job `mount.slew`.
    pub fn slew_job(&self, target: SlewTarget) -> Result<JobSnapshot, JobError> {
        self.slew_with_preemption(target, Preemption::SameKind)
    }

    /// Sequence slew. Fail if another job owns the mount.
    ///
    /// # Errors
    /// The mount resource is busy or the daemon is shutting down.
    pub fn sequence_slew_job(&self, target: SlewTarget) -> Result<JobSnapshot, JobError> {
        self.slew_with_preemption(target, Preemption::Never)
    }

    fn slew_with_preemption(
        &self,
        target: SlewTarget,
        preemption: Preemption,
    ) -> Result<JobSnapshot, JobError> {
        self.mount_job("mount.slew", preemption, move |m, ctx| async move {
            ctx.progress(None, Some("slewing"));
            match target {
                SlewTarget::Equatorial(eq) => dev(m.slew(eq, &ctx.token).await)?,
                SlewTarget::AltAz(h) => dev(m.slew_alt_az(h, &ctx.token).await)?,
            }
            Ok(json!({}))
        })
    }

    /// Park. Job `mount.park`.
    pub fn park_job(&self) -> Result<JobSnapshot, JobError> {
        self.mount_job("mount.park", Preemption::Never, |m, ctx| async move {
            dev(m.park(&ctx.token).await)?;
            Ok(json!({}))
        })
    }

    /// Find home. Job `mount.home`.
    pub fn home_job(&self) -> Result<JobSnapshot, JobError> {
        self.mount_job("mount.home", Preemption::Never, |m, ctx| async move {
            dev(m.find_home(&ctx.token).await)?;
            Ok(json!({}))
        })
    }

    /// Meridian flip. Job `mount.flip`; result `{"flipped": bool}`.
    pub fn flip_job(&self) -> Result<JobSnapshot, JobError> {
        self.mount_job("mount.flip", Preemption::Never, |m, ctx| async move {
            let flipped = dev(m.flip(&ctx.token).await)?;
            Ok(json!({ "flipped": flipped }))
        })
    }

    /// Move the focuser. Job `focuser.move`; result `{"position"}`.
    pub fn focuser_move_job(&self, target: FocuserTarget) -> Result<JobSnapshot, JobError> {
        self.run_job(
            "focuser.move",
            vec![ResourceId("focuser")],
            Preemption::Never,
            move |core, ctx| async move {
                let f = core
                    .0
                    .equipment
                    .focuser()
                    .ok_or_else(|| not_connected("focuser"))?;
                let position = dev(core.move_focuser(&f, target, &ctx.token).await)?;
                Ok(json!({ "position": position }))
            },
        )
    }

    /// Select a filter and, with `apply_focus_offset` and a connected focuser, move the focuser
    /// by the offset difference. Job `filterWheel.select`; result `{"slot","filterName",
    /// "focusDelta"}`. Also claims the focuser when it will be moved.
    pub fn filter_select_job(
        &self,
        sel: FilterSelector,
        apply_focus_offset: bool,
    ) -> Result<JobSnapshot, JobError> {
        let mut resources = vec![ResourceId("filterWheel")];
        let focuser = if apply_focus_offset {
            self.0
                .equipment
                .focuser()
                .filter(|handle| handle.is_connected())
        } else {
            None
        };
        if focuser.is_some() {
            resources.push(ResourceId("focuser"));
        }
        self.run_job(
            "filterWheel.select",
            resources,
            Preemption::Never,
            move |core, ctx| async move {
                let wheel = core
                    .0
                    .equipment
                    .filter_wheel()
                    .ok_or_else(|| not_connected("filter wheel"))?;
                let state = wheel.state();
                let caps = state.capabilities.clone().unwrap_or_default();
                let profile = core.0.profiles.active();
                let filters = &profile.settings.filters;
                let not_found =
                    |what: String| failed(ErrorKind::NotFound, format!("no filter {what}"));
                let slot: u16 = match &sel {
                    FilterSelector::Slot(s) => *s,
                    FilterSelector::Id(id) => filters
                        .iter()
                        .find(|f| f.id == *id)
                        .map(|f| f.slot)
                        .ok_or_else(|| not_found(id.to_string()))?,
                    FilterSelector::Name(n) => filters
                        .iter()
                        .find(|f| f.name == *n)
                        .or_else(|| filters.iter().find(|f| f.name.eq_ignore_ascii_case(n)))
                        .map(|f| f.slot)
                        .or_else(|| {
                            caps.names
                                .iter()
                                .position(|x| x.eq_ignore_ascii_case(n))
                                .and_then(|i| u16::try_from(i).ok())
                        })
                        .ok_or_else(|| not_found(n.clone()))?,
                };
                let offset_of = |slot: u16| -> i32 {
                    filters
                        .iter()
                        .find(|f| f.slot == slot)
                        .map(|f| f.focus_offset_steps)
                        .or_else(|| caps.focus_offsets.get(usize::from(slot)).copied())
                        .unwrap_or(0)
                };
                let old = state.status.as_ref().and_then(|s| s.slot);
                let delta = if focuser.is_some() {
                    offset_of(slot)
                        .checked_sub(old.map_or(0, offset_of))
                        .ok_or_else(|| {
                            failed(
                                ErrorKind::InvalidArgument,
                                "filter focus offset difference is out of range",
                            )
                        })?
                } else {
                    0
                };
                let reached = dev(wheel.select(slot, &ctx.token).await)?;
                let mut applied = 0;
                if delta != 0
                    && let Some(f) = focuser.filter(|handle| handle.is_connected())
                {
                    let target = FocuserTarget::Relative(delta);
                    dev(core.move_focuser(&f, target, &ctx.token).await)?;
                    applied = delta;
                }
                let name = filters
                    .iter()
                    .find(|f| f.slot == reached)
                    .map(|f| f.name.clone())
                    .or_else(|| caps.names.get(usize::from(reached)).cloned());
                Ok(json!({ "slot": reached, "filterName": name, "focusDelta": applied }))
            },
        )
    }

    /// Jog the mount (WebSocket `mount.jog`). Returns once the command is queued; the axis
    /// keeps moving until a rate of 0 arrives or the deadman time passes without a refresh.
    /// East/West drive the primary (RA) axis, North/South the secondary (Dec) axis.
    pub fn mount_jog(&self, dir: GuideDirection, rate_deg_s: f64) -> DeviceResult<()> {
        if !rate_deg_s.is_finite() {
            return Err(
                DeviceError::invalid("rate must be finite").with_reason("mount-jog-rate-invalid")
            );
        }
        // A stop is never refused: only motion is guarded. A parked mount has no motion to stop.
        if rate_deg_s == 0.0
            && self
                .0
                .equipment
                .mount()
                .and_then(|m| m.state().status)
                .is_some_and(|status| status.at_park)
        {
            return Ok(());
        }
        if rate_deg_s != 0.0 {
            if !self.0.equipment.mount().is_some_and(|m| m.is_connected()) {
                return Err(DeviceError::not_connected());
            }
            if self.mount_writable().is_err() {
                return Err(DeviceError::peer_read_only(self.leader_name().as_deref()));
            }
            if let Some(job) = self
                .0
                .jobs
                .holder(&ResourceId("mount"))
                .and_then(|id| self.0.jobs.get(id))
            {
                let error = if job.kind == ferrosky_proto::polar::POLAR_ALIGNMENT_KIND {
                    DeviceError::new(ErrorKind::Conflict, "polar alignment is driving the mount")
                        .with_reason("mount-polar-alignment-active")
                } else {
                    DeviceError::new(
                        ErrorKind::Conflict,
                        format!("the mount is busy: {}", job.kind),
                    )
                    .with_reason("mount-busy")
                    .with_arg("job", job.kind)
                };
                return Err(error);
            }
            if self
                .0
                .equipment
                .mount()
                .and_then(|m| m.state().status)
                .is_some_and(|status| status.at_park)
            {
                return Err(DeviceError::new(ErrorKind::Conflict, "the mount is parked")
                    .with_reason("mount-parked"));
            }
            if self.guider().status().state.is_guiding() {
                return Err(DeviceError::new(
                    ErrorKind::Conflict,
                    "stop guiding before moving the mount",
                )
                .with_reason("mount-stop-guiding-first"));
            }
        }
        let rate = rate_deg_s.abs();
        let (reverse_ra, reverse_dec) = {
            let profile = self.0.profiles.active();
            (
                profile.settings.telescope.reverse_ra,
                profile.settings.telescope.reverse_dec,
            )
        };
        let dir = match (dir, reverse_ra, reverse_dec) {
            (GuideDirection::East, true, _) => GuideDirection::West,
            (GuideDirection::West, true, _) => GuideDirection::East,
            (GuideDirection::North, _, true) => GuideDirection::South,
            (GuideDirection::South, _, true) => GuideDirection::North,
            (dir, _, _) => dir,
        };
        let (axis, rate_deg_s) = match dir {
            GuideDirection::East => (MountAxis::Primary, rate),
            GuideDirection::West => (MountAxis::Primary, -rate),
            GuideDirection::North => (MountAxis::Secondary, rate),
            GuideDirection::South => (MountAxis::Secondary, -rate),
        };
        self.0
            .jog_tx
            .send(JogCmd { axis, rate_deg_s })
            .map_err(|_| DeviceError::new(ErrorKind::Internal, "jog controller stopped"))
    }
}

async fn dither_between_exposures(
    guider: &GuiderService,
    due: bool,
    token: &CancellationToken,
) -> Result<(), ImagingError> {
    if !due {
        return Ok(());
    }
    if guider.status().state != GuiderState::Guiding {
        return Err(DeviceError::new(
            ErrorKind::Conflict,
            "guiding stopped before the scheduled dither",
        )
        .with_reason("guiding-stopped-before-dither")
        .into());
    }
    let report = guider
        .dither(DitherOverrides::default(), token.clone())
        .await
        .map_err(|error| guider_error(&error))?;
    if report.success {
        return Ok(());
    }
    Err(DeviceError::new(
        ErrorKind::Timeout,
        report
            .error
            .unwrap_or_else(|| "guider did not settle after dither".into()),
    )
    .into())
}

/// A guider error as a device error with its reason.
fn guider_error(error: &GuiderError) -> DeviceError {
    let (reason, detail) = match error {
        GuiderError::NotConnected => ("guider-not-connected", None),
        GuiderError::Busy => ("guider-busy", None),
        GuiderError::Cancelled => ("guider-cancelled", None),
        GuiderError::PeerReadOnly => ("peer-read-only", None),
        GuiderError::InvalidState(detail) => ("guider-invalid-state", Some(detail.clone())),
        GuiderError::Unsupported(detail) => ("guider-unsupported", Some(detail.clone())),
        GuiderError::Timeout(detail) => ("guider-timeout", Some(detail.clone())),
        GuiderError::Failed(detail) => ("guider-failed", Some(detail.clone())),
        other => ("guider-failed", Some(other.to_string())),
    };
    let plain = DeviceError::new(guider_error_kind(error), error.to_string()).with_reason(reason);
    match detail {
        Some(detail) => plain.with_arg("detail", detail),
        None => plain,
    }
}

fn guider_error_kind(error: &GuiderError) -> ErrorKind {
    match error {
        GuiderError::NotConnected => ErrorKind::NotConnected,
        GuiderError::InvalidState(_) => ErrorKind::Conflict,
        GuiderError::Busy => ErrorKind::Busy,
        GuiderError::Cancelled => ErrorKind::Cancelled,
        GuiderError::Timeout(_) => ErrorKind::Timeout,
        GuiderError::Unsupported(_) => ErrorKind::NotSupported,
        GuiderError::PeerReadOnly => ErrorKind::PeerReadOnly,
        _ => ErrorKind::Driver,
    }
}

fn configure_guider(
    imaging: &ImagingService,
    profiles: Arc<ProfileStore>,
    equipment: Arc<DeviceManager>,
    paths: &Paths,
    bus: &EventBus<Event>,
    peer: Option<Arc<ferrosky_dev_peer::PeerMirror>>,
    mgen3_library: Option<PathBuf>,
) -> GuiderService {
    let register = imaging.clone();
    let clear = imaging.clone();
    let camera = imaging.clone();
    GuiderService::configured(GuiderServiceDeps {
        profiles,
        equipment,
        guider_dir: paths.data.join("guider"),
        log_dir: Some(paths.logs.clone()),
        events: bus.emitter(|event| Event::Guider(Arc::new(event))),
        register_frame: Arc::new(move |snapshot| {
            register.publish_guide_frame(RawFrame {
                width: snapshot.width,
                height: snapshot.height,
                bit_depth: u8::try_from(snapshot.bit_depth).unwrap_or(16),
                pixels: Pixels::from_shared(snapshot.pixels),
                sensor_type: SensorType::Monochrome,
                bayer_offset: (0, 0),
                exposure_start: snapshot.time,
                exposure_duration: Duration::ZERO,
            })
        }),
        clear_frame: Arc::new(move || clear.clear_guide_frame()),
        acquire_camera: Arc::new(move |token| {
            let camera = camera.clone();
            Box::pin(async move {
                if token.is_cancelled() {
                    return Err(GuiderError::Cancelled);
                }
                let lease = camera.try_lease_guide_camera().map_err(|error| {
                    if error.kind() == ErrorKind::Busy {
                        GuiderError::Busy
                    } else {
                        GuiderError::Failed(error.to_string())
                    }
                })?;
                Ok(Box::new(lease) as Box<dyn std::any::Any + Send + Sync>)
            })
        }),
        peer,
        mgen3_library,
    })
}

/// Run the application: start the core, run `serve` (which must end when
/// [`CoreHandle::shutdown_token`] is cancelled), wait for Ctrl-C/SIGTERM or a shutdown request,
/// then perform the phased [`crate::shutdown::shutdown`] within [`crate::shutdown::BUDGET`].
pub async fn run(
    opts: CoreOptions,
    serve: impl FnOnce(CoreHandle) -> futures::future::BoxFuture<'static, anyhow::Result<()>>,
) -> anyhow::Result<()> {
    run_with_exit(opts, serve).await.map(|_| ())
}

/// Says plainly that a minimal Linux system has no CA certificates. No HTTP client can be built
/// without them, and the first one that fails would name the wrong cause.
fn require_certificates() -> anyhow::Result<()> {
    let Err(error) = reqwest::Client::builder().build() else {
        return Ok(());
    };
    #[cfg(target_os = "linux")]
    if let Some(command) = crate::indi::catalogue::certificates_command() {
        anyhow::bail!(
            "this system has no usable CA certificates, which secure connections need. \
             Install them with: {command} ({error})"
        );
    }
    anyhow::bail!(
        "no secure connections are possible; check the CA certificates of this system: {error}"
    )
}

/// Runs the daemon and returns its requested exit action once resources are released.
pub async fn run_with_exit(
    opts: CoreOptions,
    serve: impl FnOnce(CoreHandle) -> futures::future::BoxFuture<'static, anyhow::Result<()>>,
) -> anyhow::Result<RunExit> {
    require_certificates()?;
    let core = Core::start(opts).await?;
    let mut server = tokio::spawn(serve(core.clone()));
    let stop = core.shutdown_token();
    let mut result = Ok(());
    let mut server_done = false;
    tokio::select! {
        () = crate::shutdown::signal() => tracing::info!("shutdown signal received"),
        () = stop.cancelled() => tracing::info!("shutdown requested"),
        r = &mut server => {
            server_done = true;
            result = match r {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(e),
                Err(e) => Err(anyhow::anyhow!("server task failed: {e}")),
            };
        }
    }
    let started = Instant::now();
    core.request_shutdown();
    if !server_done {
        match tokio::time::timeout(crate::shutdown::SERVER_GRACE, &mut server).await {
            Ok(Ok(Err(e))) => result = Err(e),
            Ok(_) => {}
            Err(_) => {
                tracing::warn!("server did not stop in time; aborting it");
                server.abort();
            }
        }
    }
    crate::shutdown::shutdown(
        &core,
        crate::shutdown::BUDGET.saturating_sub(started.elapsed()),
    )
    .await;
    result.map(|()| core.0.exit.outcome())
}
