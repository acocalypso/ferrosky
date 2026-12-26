// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/InternalGuider.cs

//! The internal guider over `ferrosky-guide-engine` (regions `IDevice`, `IGuider`, `IAdvancedGuider` with the Guiding Coach and the incident recorder, engine events, the stores of the calibration, backlash, periodic error, pulse and play model, helpers). Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/InternalGuider.cs`.
//!
//! [`InternalGuider`] owns one engine [`Guider`] per connection ("session"). The session takes
//! its frames from the guide camera slot ([`GuideCameraSource`], holding the slot's capture
//! block and an optional job lease until the session ends) or from the engine's simulator
//! ([`crate::sim::SimGuider`]), sends its pulses to the mount ([`MountPulseOutput`]) or to the
//! guide camera's ST4 port ([`CameraSt4PulseOutput`]) and reads the mount and rotator through
//! [`FerroskyMountState`]. All pulse outputs record into one shared [`PulseLog`]
//! ([`InternalGuider::pulse_log`]) for the pulse-jitter metric.
//!
//! **Threading.** The engine loop runs on a dedicated OS thread (`ferrosky-guider`) with its
//! own current-thread tokio runtime, so guiding is isolated from the worker pool and from the
//! rayon pool used by image preparation (ARCHITECTURE §10.3; on the Pi the 26 MP capture loop
//! keeps the workers busy). Engine commands are issued inside that runtime's context and their
//! futures run on it; the engine's event handler runs on the loop and only updates in-memory
//! state, the status `watch` and the notification `broadcast`. Store writes (calibration,
//! backlash) go to the runtime's blocking pool. The guide log is written synchronously by the
//! engine's `GuideLogBridge`, one short line per event, as PINS does.
//!
//! **M7.** Each session has a [`GuidingCoach`] hosted by [`GuidingCoachHost`] (reports in
//! `<data>/guider/coach`). The coach runs in the guide runtime's context (its session future on
//! that runtime's blocking pool), so the loops it starts run on the guide thread like every
//! other loop. The [`IncidentStore`] (`<data>/guider/incidents`) belongs to the guider, not the
//! session: incidents stay readable and manageable while disconnected, and its saved/deleted
//! callbacks (which may run on the store's save thread) become
//! [`GuiderNotification::Incident`]s. The learned periodic error (`periodic-error.json`), pulse
//! model (`pulse-model.json`) and Dec play model (`backlash-play-model.json`, at most once a
//! minute, plus on every state change and at disconnect) are stored per profile and mount and
//! restored at connect. Store writes go through one ordered queue on the blocking pool
//! ([`InternalGuider::flush_stores`] waits for it).
//!
//! Deviations from PINS: NINA notifications become [`GuiderNotification`]s and `tracing` logs;
//! permanently dismissed one-time hints are kept in `<data>/guider/dismissed-hints.json` per
//! profile (PINS: a plugin setting); the
//! settings live in the profile (`settings.guiding.internal`), so a Dec-flip setting corrected by
//! the post-flip self-check is kept in memory and reported through [`InternalGuider::options`]
//! for the application to persist; the engine has no camera lease, so a dark library build
//! only checks that the loop is stopped and refuses loop starts while it runs. `stop_guiding`
//! stops the exposures, as NINA's `StopGuiding` does (and the PHD2 source).

use std::any::Any;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::meta::RmsMeta;
use ferrosky_equipment::{CameraHandle, MountHandle, RotatorHandle};
use ferrosky_guide_engine::algorithms::backlash_store::BacklashStore;
use ferrosky_guide_engine::algorithms::periodic_error::PeriodicErrorModel;
use ferrosky_guide_engine::algorithms::periodic_error_store::{
    PeriodicErrorKey, PeriodicErrorStore,
};
use ferrosky_guide_engine::algorithms::play_model_backlash::{PlayModelState, PlayModelValues};
use ferrosky_guide_engine::algorithms::play_model_store::PlayModelStore;
use ferrosky_guide_engine::algorithms::pulse_model::PulseModelState;
use ferrosky_guide_engine::algorithms::pulse_model_store::{PulseModelKey, PulseModelStore};
use ferrosky_guide_engine::calibration::calibration_data::CalibrationData;
use ferrosky_guide_engine::calibration::store::{
    CalibrationKey, CalibrationStore, CalibrationValidity,
};
use ferrosky_guide_engine::coach::models::{CoachOptions, coach_codes, coach_phases};
use ferrosky_guide_engine::coach::{GuidingCoach, LiveHintAnalyser};
use ferrosky_guide_engine::core::DecGuideMode;
use ferrosky_guide_engine::core::{
    CameraSource, CaptureRequest, Clock, GuideDirection, GuideFrame, GuideOptics, GuidePoint,
    MountState, PulseError, PulseOutput, SystemClock, Time,
};
use ferrosky_guide_engine::guiding::events::GuiderEvent;
use ferrosky_guide_engine::guiding::{
    GuideErrorCode, GuideErrorSeverity, Guider, GuiderSettings, GuiderState as EngineState,
    SettleResult,
};
use ferrosky_guide_engine::imaging::dark_library::{DarkLibrary, MasterDarkBuilder};
use ferrosky_guide_engine::imaging::frame_preprocessor::FramePreprocessor;
use ferrosky_guide_engine::incidents::model::IncidentTags;
use ferrosky_guide_engine::incidents::store::{IncidentStore, IncidentStoreOptions};
use ferrosky_guide_engine::logging::guide_log_bridge::pulse_model_text;
use ferrosky_guide_engine::logging::guide_log_bridge::{GuideLogBridge, GuideLogContext};
use ferrosky_guide_engine::logging::guiding_log::{GuidingLog, GuidingLogOptions};
use ferrosky_guide_engine::multi_star::types::StarSelectionError;
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::simulator::SimulatorFault;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use ferrosky_profile::InternalGuiderOptions;
use ferrosky_profile::settings::GuidePulseOutput;
use futures::future::BoxFuture;
use jiff::Timestamp;
use jiff::civil::Date;
use parking_lot::Mutex;
use tokio::runtime::Handle;
use tokio::sync::{broadcast, oneshot, watch};

use super::advanced::{
    alert, algorithm_state, calibration_info, dec_backlash_state, dec_drift_state, descriptors,
    star_info, star_lost, state_of, stats_info, step_record, timing_info,
};
use super::coach_mapping;
use super::dark_library_files::{DarkLibraryFiles, DarkLoad};
use super::guide_camera_source::GuideCameraSource;
use super::guide_log_files::{GuideLogFiles, guide_log_night};
use super::guiding_coach_host::GuidingCoachHost;
use super::incident_archive::{self, ArchiveSources};
use super::incident_mapping;
use super::mount_adapters::{
    CameraSt4PulseOutput, DEFAULT_ROTATOR_SETTLE, FerroskyMountState, MountPulseOutput,
    MountStateOptions, PulseLog, PulseRecord,
};
use super::options::{self, DEFAULT_SETTLE, engine_settings, settle_params};
use super::store_file;
use crate::advanced::{CoachReport, CoachStartResult, CoachStatus};
use crate::rms::rms_of_steps;
use crate::{
    AdvancedGuider, AdvancedGuiderStatus, CalibrationInfo, CalibrationPoint, DitherSpec,
    GuideFrameSnapshot, GuideIncident, GuideIncidentAction, GuideIncidentEvent, GuideIncidentImage,
    GuideIncidentList, GuideIncidentRecorder, GuideStepRecord, Guider as HostGuider, GuiderAlert,
    GuiderError, GuiderNote, GuiderNotification, GuiderSettingDescriptor, GuiderSource,
    GuiderState, GuiderStatus, GuidingCoachApi, LockPosition, SettleProgress, SettleReport,
    SettleSpec, StarInfo, StarSelection,
};

/// Guide steps kept for `steps_after`, `recent_steps` and the RMS windows: over an hour of 2 s
/// frames (C# `MaxSteps`).
pub const MAX_STEPS: usize = 2000;

/// Alerts kept for `recent_alerts` (C# `MaxAlerts`).
pub const MAX_ALERTS: usize = 300;

/// Steps of the RMS shown in the status when the engine has no statistics window setting.
const STATUS_RMS_STEPS: usize = 100;

/// Bound of a disconnect's wait for the loop to stop (C# `DisconnectTimeout`).
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a disconnect waits for a cancelled dark library build (C# `DarkBuildStopTimeout`).
const DARK_BUILD_STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Added to the exposures of the auto-select attempts (C# `AutoSelectTimeoutMargin`).
const AUTO_SELECT_TIMEOUT_MARGIN: Duration = Duration::from_secs(20);

/// How often `start_guiding` checks a calibration started elsewhere (C# `CalibrationPollInterval`).
const CALIBRATION_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Most frames per dark exposure (C# `MaxDarkFramesPerExposure`).
const MAX_DARK_FRAMES_PER_EXPOSURE: u32 = 50;

/// Tolerance when matching the requested exposure range to the dark steps.
const DARK_EXPOSURE_TOLERANCE: f64 = 1e-9;

/// PHD2's standard dark exposure steps, seconds (C# `DarkExposures`).
pub const DARK_EXPOSURES: [f64; 23] = [
    0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0, 6.0, 7.0, 8.0,
    9.0, 10.0, 15.0, 20.0, 30.0,
];

/// Name of the calibration store under the guider directory.
pub const CALIBRATION_STORE: &str = "calibrations.json";

/// Name of the learned Dec backlash pulse store under the guider directory.
pub const BACKLASH_STORE: &str = "backlash.json";

/// Name of the learned periodic error store under the guider directory.
pub const PERIODIC_ERROR_STORE: &str = "periodic-error.json";

/// Name of the learned pulse model store under the guider directory.
pub const PULSE_MODEL_STORE: &str = "pulse-model.json";

/// Name of the learned Dec backlash play model store under the guider directory.
pub const PLAY_MODEL_STORE: &str = "backlash-play-model.json";

/// Name of the permanently dismissed one-time hints under the guider directory.
pub const DISMISSED_HINTS_FILE: &str = "dismissed-hints.json";

/// Folder of the flight recorder's incidents under the guider directory.
pub const INCIDENT_DIRECTORY: &str = "incidents";

/// How long a disconnect waits for a cancelled coach session to restore the guider (C#
/// `CoachCancelTimeout`).
const COACH_CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a disconnect waits for an open incident to be saved (C# `IncidentFlushTimeout`).
const INCIDENT_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

/// A learned play model is stored at most once per interval while guiding (C#
/// `PlayModelSaveInterval`).
pub const PLAY_MODEL_SAVE_INTERVAL: Duration = Duration::from_secs(60);

/// A discarded curve deletes the stored one only when its period matches within this share
/// (C# `SameStoredPeriodTolerance`).
const SAME_STORED_PERIOD_TOLERANCE: f64 = 1e-3;

/// Free disk space of a folder, bytes (the incident store's disk-space guard).
pub type FreeBytesFn = Arc<dyn Fn(&Path) -> u64 + Send + Sync>;

/// Capacity of the notification channel.
const NOTIFICATION_CAPACITY: usize = 1024;

/// Construction parameters of an [`InternalGuider`].
#[derive(Clone)]
pub struct InternalGuiderConfig {
    /// `<data>/guider`: calibrations, backlash, darks and guide logs.
    pub guider_dir: PathBuf,
    /// Active profile id (calibration and backlash keys).
    pub profile_id: String,
    /// Active profile name (guide log header).
    pub profile_name: String,
    /// `settings.guiding.internal`.
    pub options: InternalGuiderOptions,
    /// Guide focal length used when the options leave it at 0 (mm; 0 = unknown).
    pub fallback_focal_length_mm: f64,
    /// The guide camera slot (`None`: connecting fails).
    pub guide_camera: Option<CameraHandle>,
    /// The mount slot (`None`: looping works, guiding through the mount does not).
    pub mount: Option<MountHandle>,
    /// The rotator slot.
    pub rotator: Option<RotatorHandle>,
    /// PHD2 dark library directories searched as the read-only fallback (`None`: PHD2's
    /// defaults of the user profile; tests pass an empty list).
    pub phd2_dark_directories: Option<Vec<PathBuf>>,
    /// How long after its last change the rotator counts as turning (PINS: two device polls).
    pub rotator_settle: Duration,
    /// Imaging camera scale, ″/px, for the coach's grade and the incident tags (`None` =
    /// unknown; see [`super::guiding_coach_host::imaging_scale`]).
    pub imaging_scale_arcsec: Option<f64>,
    /// The profile's settle criteria (coach trials; C# `SettleFromProfile`).
    pub settle: SettleSpec,
    /// Site latitude and longitude, degrees, masked in incident archives.
    pub site: Option<(f64, f64)>,
    /// The application's log folder (`ferroskyd.<date>.log`) for the incident archives' log
    /// excerpt; `None` = none.
    pub app_log_directory: Option<PathBuf>,
    /// Free disk space of a folder (incident disk-space guard); `None` = no guard.
    pub free_bytes: Option<FreeBytesFn>,
}

impl InternalGuiderConfig {
    /// A configuration with defaults for everything but the guider directory and the profile.
    #[must_use]
    pub fn new(guider_dir: impl Into<PathBuf>, profile_id: impl Into<String>) -> Self {
        Self {
            guider_dir: guider_dir.into(),
            profile_id: profile_id.into(),
            profile_name: String::new(),
            options: InternalGuiderOptions::default(),
            fallback_focal_length_mm: 0.0,
            guide_camera: None,
            mount: None,
            rotator: None,
            phd2_dark_directories: None,
            rotator_settle: DEFAULT_ROTATOR_SETTLE,
            imaging_scale_arcsec: None,
            settle: DEFAULT_SETTLE,
            site: None,
            app_log_directory: None,
            free_bytes: None,
        }
    }
}

/// Where the session's frames and pulses come from.
#[derive(Clone)]
pub(crate) enum Backend {
    /// The guide camera, mount and rotator slots.
    Equipment,
    /// The engine simulator (C# `GuideSource = Simulator`).
    Simulator {
        /// Fixed scenario; `None` takes `options.simulator_scenario` at each connect.
        scenario: Option<Box<SimulatorScenario>>,
        /// Virtual time for tests; `None` runs on the system clock.
        clock: Option<Arc<VirtualClock>>,
    },
}

/// The pause switches read by the mount state on every snapshot (C# `RefreshCachedOptions`).
struct Switches {
    pause_when_slewing: AtomicBool,
    pause_when_tracking_off: AtomicBool,
}

/// What the event handler needs to persist calibrations and backlash pulses.
#[derive(Clone, Debug)]
struct SessionKeys {
    camera_name: String,
    mount_name: String,
    binning: i32,
    focal_length_mm: f64,
    pixel_size_um: f64,
}

/// The latest frame with its overlay; the pixels are copied for a snapshot on first request.
struct FrameEntry {
    frame: Arc<GuideFrame>,
    stars: Vec<StarInfo>,
    lock: GuidePoint,
    pixels: Option<Arc<[u16]>>,
}

#[derive(Default)]
struct Data {
    steps: VecDeque<GuideStepRecord>,
    alerts: VecDeque<GuiderAlert>,
    next_seq: u64,
    last_processing_ms: f64,
    frame: Option<FrameEntry>,
    star_count: u32,
    calibration_step: String,
    calibration_progress: f64,
    settle_status: String,
    /// Engine time at which the current settle began.
    settle_began: Option<jiff::Timestamp>,
    last_alert: Option<GuiderAlert>,
    dark_library: String,
    keys: Option<SessionKeys>,
    /// Where the session's incidents are recorded (C# `IncidentTagsNow`, fixed per session).
    incident_tags: Option<IncidentTags>,
}

/// The learned play model waiting to be stored (C# `pendingPlayModel`, `playModelStoredAt`).
#[derive(Default)]
struct PlayModelQueue {
    pending: Option<PendingPlayModel>,
    stored_at: Option<Time>,
}

struct PendingPlayModel {
    key: PulseModelKey,
    state: PlayModelState,
    values: PlayModelValues,
    in_use: bool,
}

/// A store write for the ordered queue.
type StoreJob = Box<dyn FnOnce(&Inner) + Send>;

/// The ordered store-write queue: jobs and whether a drainer runs.
#[derive(Default)]
struct StoreQueue {
    jobs: VecDeque<StoreJob>,
    running: bool,
}

/// What a connect restores from the stores.
struct Restored {
    backlash: Option<ferrosky_guide_engine::algorithms::BacklashState>,
    periodic_error: Option<PeriodicErrorModel>,
    pulse_model: Option<PulseModelState>,
    play_model: Option<PlayModelState>,
    dismissed_hints: Vec<String>,
}

/// The M7 part of the advanced status.
#[derive(Default)]
struct M7Status {
    hints: Vec<crate::advanced::CoachFinding>,
    coach_running: bool,
    ra_algorithm_state: Option<crate::GuideAlgorithmStateInfo>,
    dec_algorithm_state: Option<crate::GuideAlgorithmStateInfo>,
    dec_drift: Option<crate::DecDriftStateInfo>,
    dec_backlash_pulse_ms: Option<i32>,
    dec_backlash: Option<crate::DecBacklashStateInfo>,
}

/// The incident store budgets of `o` (C# `IncidentStoreOptionsNow`).
fn incident_store_options(o: &InternalGuiderOptions) -> IncidentStoreOptions {
    IncidentStoreOptions {
        budget_bytes: i64::from(o.incident_budget_mb) * IncidentStoreOptions::MB,
        ..IncidentStoreOptions::default()
    }
}

/// The open guide log of a session.
struct GuideLogSession {
    log: Arc<GuidingLog>,
    bridge: Arc<GuideLogBridge>,
    night: Date,
}

/// One connection: the engine guider, its runtime thread and its hardware adapters.
struct Session {
    engine: Arc<Guider>,
    rt: Handle,
    stop_thread: Mutex<Option<oneshot::Sender<()>>>,
    loop_ct: CancellationToken,
    camera: Arc<dyn CameraSource>,
    slot_camera: Option<Arc<GuideCameraSource>>,
    mount_state: Arc<dyn MountState>,
    clock: Arc<dyn Clock>,
    darks: Arc<DarkLibrary>,
    simulator: Option<Arc<Simulator>>,
    uses_st4: bool,
    camera_name: String,
    mount_name: String,
    guide_log: Mutex<Option<GuideLogSession>>,
    coach: GuidingCoach,
}

impl Session {
    /// Runs `f` with the engine inside the guide runtime's context, so anything the engine
    /// spawns runs on the guide thread.
    fn with_engine<R>(&self, f: impl FnOnce(&Guider) -> R) -> R {
        let _enter = self.rt.enter();
        f(&self.engine)
    }

    /// Stops the loop and waits for it (engine `StopCaptureAsync`).
    async fn stop_capture(&self) {
        // awaited here: the loop task's handle and the camera abort need no guide runtime
        // context, and a loop that never yields (virtual time) cannot starve it
        if tokio::time::timeout(DISCONNECT_TIMEOUT, self.engine.stop_capture())
            .await
            .is_err()
        {
            tracing::warn!(
                "InternalGuider: the guide loop did not stop within {} s",
                DISCONNECT_TIMEOUT.as_secs()
            );
        }
    }

    fn close_guide_log(&self) {
        if let Some(g) = self.guide_log.lock().take() {
            g.bridge.dispose();
            g.log.close();
        }
    }

    fn end(&self) {
        self.loop_ct.cancel();
        self.close_guide_log();
        if let Some(c) = &self.slot_camera {
            c.release();
        }
        if let Some(tx) = self.stop_thread.lock().take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.end();
    }
}

/// Starts the dedicated guide thread and returns its runtime handle and stop signal.
async fn spawn_guide_thread() -> Result<(Handle, oneshot::Sender<()>), GuiderError> {
    let (handle_tx, handle_rx) = oneshot::channel();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    std::thread::Builder::new()
        .name("ferrosky-guider".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .thread_name("ferrosky-guider")
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = handle_tx.send(Err(e.to_string()));
                    return;
                }
            };
            let _ = handle_tx.send(Ok(rt.handle().clone()));
            rt.block_on(async {
                let _ = stop_rx.await;
            });
            rt.shutdown_timeout(Duration::from_secs(2));
        })
        .map_err(|e| GuiderError::Failed(format!("guide thread could not start: {e}")))?;
    let handle = handle_rx
        .await
        .map_err(|_| GuiderError::Failed("guide thread ended".into()))?
        .map_err(|e| GuiderError::Failed(format!("guide runtime could not start: {e}")))?;
    Ok((handle, stop_tx))
}

/// Pulse output without a mount: looping works, a pulse fails.
struct NoMountOutput;

impl PulseOutput for NoMountOutput {
    fn name(&self) -> String {
        "Mount".to_owned()
    }
    fn is_connected(&self) -> bool {
        false
    }
    fn supports_simultaneous_pulses(&self) -> bool {
        false
    }
    fn pulse<'a>(
        &'a self,
        _dir: GuideDirection,
        _duration_ms: i32,
        _ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PulseError>> {
        Box::pin(async { Err(PulseError::Failed("no mount is selected".to_owned())) })
    }
}

/// Records the pulses of another output (the simulator's mount) in the shared [`PulseLog`].
struct LoggedOutput {
    inner: Arc<dyn PulseOutput>,
    log: PulseLog,
}

impl PulseOutput for LoggedOutput {
    fn name(&self) -> String {
        self.inner.name()
    }
    fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }
    fn supports_simultaneous_pulses(&self) -> bool {
        self.inner.supports_simultaneous_pulses()
    }
    fn pulse<'a>(
        &'a self,
        dir: GuideDirection,
        duration_ms: i32,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PulseError>> {
        Box::pin(async move {
            let issued_at = Time::now();
            let issued = Instant::now();
            let r = self.inner.pulse(dir, duration_ms, ct).await;
            if duration_ms > 0 {
                self.log.record(PulseRecord {
                    issued,
                    returned: Instant::now(),
                    issued_at,
                    commanded_ms: duration_ms,
                    direction: dir,
                    ok: r.is_ok(),
                });
            }
            r
        })
    }
}

/// Shared state of an [`InternalGuider`] (also reached from the engine's event handler).
struct Inner {
    source: GuiderSource,
    backend: Backend,
    guider_dir: PathBuf,
    profile_id: String,
    profile_name: String,
    fallback_focal_length_mm: Mutex<f64>,
    rotator_settle: Duration,
    equipment: Mutex<(
        Option<CameraHandle>,
        Option<MountHandle>,
        Option<RotatorHandle>,
    )>,
    options: Mutex<InternalGuiderOptions>,
    dark_files: DarkLibraryFiles,
    log_files: GuideLogFiles,
    pulse_log: PulseLog,
    status: watch::Sender<GuiderStatus>,
    notes: broadcast::Sender<GuiderNotification>,
    data: Mutex<Data>,
    session: Mutex<Option<Arc<Session>>>,
    connect_lock: tokio::sync::Mutex<()>,
    lease: Mutex<Option<Box<dyn Any + Send + Sync>>>,
    store_gate: Mutex<()>,
    switches: Arc<Switches>,
    start_generation: AtomicU64,
    building_darks: AtomicBool,
    dark_build_ct: Mutex<Option<CancellationToken>>,
    auto_select: Mutex<Option<Vec<oneshot::Sender<bool>>>>,
    incidents: Arc<IncidentStore>,
    coach_host: Arc<GuidingCoachHost>,
    play_model: Mutex<PlayModelQueue>,
    store_queue: Mutex<StoreQueue>,
    settle: SettleSpec,
    site: Option<(f64, f64)>,
    app_log_directory: Option<PathBuf>,
}

/// The internal guider (C# `InternalGuider`). See the module documentation.
#[derive(Clone)]
pub struct InternalGuider {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for InternalGuider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InternalGuider")
            .field("source", &self.inner.source)
            .field("state", &self.inner.status.borrow().state)
            .finish_non_exhaustive()
    }
}

fn report(r: &SettleResult, started: Instant) -> SettleReport {
    SettleReport {
        success: r.success,
        error: r.error.clone(),
        total_frames: u32::try_from(r.total_frames).unwrap_or(0),
        dropped_frames: u32::try_from(r.dropped_frames).unwrap_or(0),
        duration_s: started.elapsed().as_secs_f64(),
    }
}

impl InternalGuider {
    /// A disconnected internal guider on the guide camera slot.
    #[must_use]
    pub fn new(config: InternalGuiderConfig) -> Self {
        Self::with_backend(config, Backend::Equipment, GuiderSource::Internal)
    }

    pub(crate) fn with_backend(
        config: InternalGuiderConfig,
        backend: Backend,
        source: GuiderSource,
    ) -> Self {
        let (status, _) = watch::channel(GuiderStatus {
            source,
            exposure_s: Some(config.options.exposure_s),
            ..GuiderStatus::default()
        });
        let (notes, _) = broadcast::channel(NOTIFICATION_CAPACITY);
        let dark_files = match config.phd2_dark_directories {
            Some(dirs) => DarkLibraryFiles::with_phd2_directories(&config.guider_dir, dirs),
            None => DarkLibraryFiles::new(&config.guider_dir),
        };
        let switches = Arc::new(Switches {
            pause_when_slewing: AtomicBool::new(config.options.pause_when_slewing),
            pause_when_tracking_off: AtomicBool::new(config.options.pause_when_tracking_off),
        });
        // incidents stay readable while the guider is not connected (the next morning)
        let free_bytes = config
            .free_bytes
            .clone()
            .map(|f| -> Box<dyn Fn(&Path) -> u64 + Send + Sync> { Box::new(move |p: &Path| f(p)) });
        let incidents = Arc::new(IncidentStore::new(
            config.guider_dir.join(INCIDENT_DIRECTORY),
            incident_store_options(&config.options),
            free_bytes,
        ));
        let inner = Arc::new_cyclic(|weak: &Weak<Inner>| {
            let (w1, w2, w3, w4) = (weak.clone(), weak.clone(), weak.clone(), weak.clone());
            let coach_host = Arc::new(GuidingCoachHost::new(
                config.guider_dir.join(GuidingCoachHost::REPORT_DIRECTORY),
                Box::new(move |name| {
                    w1.upgrade()
                        .and_then(|i| options::get(&i.options.lock(), name))
                }),
                Box::new(move |name, value| match w2.upgrade() {
                    Some(i) => i.try_set_setting(name, value),
                    None => Err("the guider is gone".to_owned()),
                }),
                Box::new(move || settle_params(&w3.upgrade().map_or(DEFAULT_SETTLE, |i| i.settle))),
                Box::new(move || {
                    w4.upgrade()
                        .is_some_and(|i| i.building_darks.load(Ordering::Acquire))
                }),
            ));
            coach_host.set_imaging_scale(config.imaging_scale_arcsec);
            coach_host.set_profile_name(Some(config.profile_name.clone()));
            Inner {
                source,
                backend,
                log_files: GuideLogFiles::new(&config.guider_dir),
                guider_dir: config.guider_dir,
                profile_id: config.profile_id,
                profile_name: config.profile_name,
                fallback_focal_length_mm: Mutex::new(config.fallback_focal_length_mm),
                rotator_settle: config.rotator_settle,
                equipment: Mutex::new((config.guide_camera, config.mount, config.rotator)),
                options: Mutex::new(config.options),
                dark_files,
                pulse_log: PulseLog::default(),
                status,
                notes,
                data: Mutex::new(Data {
                    next_seq: 1,
                    ..Data::default()
                }),
                session: Mutex::new(None),
                connect_lock: tokio::sync::Mutex::new(()),
                lease: Mutex::new(None),
                store_gate: Mutex::new(()),
                switches,
                start_generation: AtomicU64::new(0),
                building_darks: AtomicBool::new(false),
                dark_build_ct: Mutex::new(None),
                auto_select: Mutex::new(None),
                incidents,
                coach_host,
                play_model: Mutex::new(PlayModelQueue::default()),
                store_queue: Mutex::new(StoreQueue::default()),
                settle: config.settle,
                site: config.site,
                app_log_directory: config.app_log_directory,
            }
        });
        // C# `incidents.Saved += OnIncidentSaved` / `Deleted += OnIncidentDeleted`: also while
        // disconnected; may run on the store's save thread
        let weak = Arc::downgrade(&inner);
        inner.incidents.on_saved(Arc::new(move |summary| {
            if let Some(i) = weak.upgrade() {
                i.on_incident_saved(summary);
            }
        }));
        let weak = Arc::downgrade(&inner);
        inner.incidents.on_deleted(Arc::new(move |id| {
            if let Some(i) = weak.upgrade() {
                i.notify(GuiderNotification::Incident(Box::new(GuideIncidentEvent {
                    action: GuideIncidentAction::Deleted,
                    id: id.to_owned(),
                    summary: None,
                })));
            }
        }));
        Self { inner }
    }

    /// Waits until the queued store writes (periodic error, pulse and play model, dismissed
    /// hints) are done.
    pub async fn flush_stores(&self) {
        while self.inner.store_queue_busy() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Sets the imaging camera scale, ″/px (equipment or profile change).
    pub fn set_imaging_scale(&self, scale_arcsec: Option<f64>) {
        self.inner.coach_host.set_imaging_scale(scale_arcsec);
    }

    /// The incident store (`<data>/guider/incidents`; synchronous file I/O).
    #[must_use]
    pub fn incident_store(&self) -> Arc<IncidentStore> {
        self.inner.incidents.clone()
    }

    /// The pulse log shared by every pulse output of this guider (pulse-jitter metric).
    #[must_use]
    pub fn pulse_log(&self) -> PulseLog {
        self.inner.pulse_log.clone()
    }

    /// The options in use, including a Dec-flip setting corrected by the post-flip self-check
    /// (the application persists it into `settings.guiding.internal`).
    #[must_use]
    pub fn options(&self) -> InternalGuiderOptions {
        self.inner.options.lock().clone()
    }

    /// Replaces the options (profile change); a connected session applies them between frames
    /// (C# `ApplySettingsIfConnected`). `PulseOutput` and the simulator scenario apply at the
    /// next connect.
    ///
    /// # Errors
    /// An option the M5 engine does not support.
    pub fn set_options(&self, options: InternalGuiderOptions) -> Result<(), GuiderError> {
        options::check_supported(&options).map_err(GuiderError::InvalidState)?;
        let darks_changed = {
            let mut o = self.inner.options.lock();
            let changed = o.use_dark_library != options.use_dark_library
                || o.binning != options.binning
                || o.gain != options.gain
                || o.offset != options.offset;
            *o = options;
            changed
        };
        self.inner.apply_settings_if_connected();
        if darks_changed {
            self.inner.reload_darks_in_background();
        }
        Ok(())
    }

    /// Sets the guide focal length used when the options leave it at 0 (equipment change).
    pub fn set_fallback_focal_length(&self, focal_length_mm: f64) {
        *self.inner.fallback_focal_length_mm.lock() = focal_length_mm;
        self.inner.apply_settings_if_connected();
    }

    /// Replaces the equipment handles; used at the next connect.
    pub fn set_equipment(
        &self,
        guide_camera: Option<CameraHandle>,
        mount: Option<MountHandle>,
        rotator: Option<RotatorHandle>,
    ) {
        *self.inner.equipment.lock() = (guide_camera, mount, rotator);
    }

    /// Connects and keeps `lease` (e.g. the job manager's resource claim on the guide camera)
    /// together with the guide camera's capture block until the guider disconnects.
    ///
    /// # Errors
    /// As [`HostGuider::connect`].
    pub async fn connect_with_lease(
        &self,
        lease: Box<dyn Any + Send + Sync>,
        ct: &CancellationToken,
    ) -> Result<(), GuiderError> {
        *self.inner.lease.lock() = Some(lease);
        let r = self.inner.connect(ct).await;
        // a lease not taken by the session (connect failed or already connected) is dropped
        self.inner.lease.lock().take();
        r
    }

    /// The engine simulator of the running session (simulator source only).
    #[must_use]
    pub fn simulator(&self) -> Option<Arc<Simulator>> {
        self.inner.session().and_then(|s| s.simulator.clone())
    }

    /// The guide log of the running session.
    #[must_use]
    pub fn guide_log_directory(&self) -> PathBuf {
        self.inner.log_files.directory().to_path_buf()
    }

    /// The guider data directory (`<data>/guider`).
    #[must_use]
    pub fn guider_dir(&self) -> &std::path::Path {
        &self.inner.guider_dir
    }

    /// The engine guider of the running session, for diagnostics.
    #[must_use]
    pub fn engine(&self) -> Option<Arc<Guider>> {
        self.inner.session().map(|s| s.engine.clone())
    }
}

impl Inner {
    fn session(&self) -> Option<Arc<Session>> {
        self.session.lock().clone()
    }

    fn require_session(&self) -> Result<Arc<Session>, GuiderError> {
        self.session().ok_or(GuiderError::NotConnected)
    }

    fn notify(&self, n: GuiderNotification) {
        let _ = self.notes.send(n);
    }

    fn refuse_while_building_darks(&self) -> Result<(), GuiderError> {
        if self.building_darks.load(Ordering::Acquire) {
            return Err(GuiderError::Busy);
        }
        Ok(())
    }

    fn engine_settings_now(
        &self,
        session: Option<&Session>,
    ) -> Result<GuiderSettings, GuiderError> {
        let o = self.options.lock().clone();
        let fallback = *self.fallback_focal_length_mm.lock();
        let mut s = engine_settings(&o, fallback).map_err(GuiderError::InvalidState)?;
        if let Some(sim) = session.and_then(|s| s.simulator.as_ref()) {
            s.focal_length_mm = sim.scenario.camera.focal_length_mm;
            s.pixel_size_um = sim.scenario.camera.pixel_size_um;
        }
        Ok(s)
    }

    fn refresh_switches(&self) {
        let o = self.options.lock();
        self.switches
            .pause_when_slewing
            .store(o.pause_when_slewing, Ordering::Relaxed);
        self.switches
            .pause_when_tracking_off
            .store(o.pause_when_tracking_off, Ordering::Relaxed);
    }

    /// C# `ApplySettingsIfConnected`.
    fn apply_settings_if_connected(&self) {
        self.refresh_switches();
        let Some(s) = self.session() else {
            let exposure = self.options.lock().exposure_s;
            self.status.send_modify(|st| st.exposure_s = Some(exposure));
            return;
        };
        match self.engine_settings_now(Some(&s)) {
            Ok(settings) => {
                let scale = settings.pixel_scale(s.camera.pixel_size_um());
                let exposure = settings.exposure_ms / 1000.0;
                if let Some(k) = self.data.lock().keys.as_mut() {
                    k.binning = settings.binning;
                    k.focal_length_mm = settings.focal_length_mm;
                }
                let known = settings.focal_length_mm > 0.0;
                s.with_engine(|g| g.update_settings(settings));
                self.status.send_modify(|st| {
                    st.exposure_s = Some(exposure);
                    st.pixel_scale_arcsec = known.then_some(scale);
                });
            }
            Err(e) => tracing::warn!("InternalGuider: settings not applied: {e}"),
        }
    }

    fn reload_darks_in_background(self: &Arc<Self>) {
        if let Some(s) = self.session() {
            let inner = self.clone();
            let rt = s.rt.clone();
            rt.spawn_blocking(move || inner.load_darks(&s));
        }
    }

    /// C# `LoadDarks`: the native library, else PHD2's, into the session's dark library.
    fn load_darks(&self, s: &Session) {
        let o = self.options.lock().clone();
        if !o.use_dark_library || s.simulator.is_some() {
            s.darks.clear();
            self.data.lock().dark_library.clear();
            return;
        }
        let cam = &s.camera;
        let load = self.dark_files.load(
            &s.camera_name,
            cam.sensor_width(),
            cam.sensor_height(),
            i32::from(o.binning.max(1)),
            o.gain.unwrap_or(-1),
            o.offset.unwrap_or(-1),
        );
        s.darks.clear();
        let text = match load {
            DarkLoad::Found(l) => {
                let name = l
                    .source
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let n = l.frames.len();
                for f in l.frames {
                    s.darks.add(f);
                }
                s.darks.set_name(Some(name.clone()));
                tracing::info!("InternalGuider: dark library {name} ({n} darks)");
                format!("{name} ({n} darks)")
            }
            DarkLoad::Mismatch(why) => {
                tracing::warn!("InternalGuider: {why}");
                String::new()
            }
            DarkLoad::None => {
                tracing::info!("InternalGuider: no dark library found for the guide camera");
                String::new()
            }
        };
        self.data.lock().dark_library = text;
    }

    // ---- stores ----------------------------------------------------------------------------

    fn calibration_store_path(&self) -> PathBuf {
        self.guider_dir.join(CALIBRATION_STORE)
    }

    fn backlash_store_path(&self) -> PathBuf {
        self.guider_dir.join(BACKLASH_STORE)
    }

    fn load_calibration_store(&self) -> CalibrationStore {
        store_file::read(
            &self.calibration_store_path(),
            CalibrationStore::from_json,
            CalibrationStore::new,
            "calibrations",
        )
    }

    fn load_backlash_store(&self) -> BacklashStore {
        store_file::read(
            &self.backlash_store_path(),
            BacklashStore::from_json,
            BacklashStore::new,
            "backlash store",
        )
    }

    /// The camera and mount names of the next session (C# `GuideCameraName`, mount part of
    /// `CalibrationKeyNow`).
    fn names_now(&self) -> Option<(String, String)> {
        match &self.backend {
            Backend::Simulator { .. } => Some(("Simulator".into(), "Simulator".into())),
            Backend::Equipment => {
                let (cam, mount, _) = self.equipment.lock().clone();
                let camera = GuideCameraSource::name_of(cam.as_ref()?)?;
                let st4 = self.options.lock().pulse_output == GuidePulseOutput::CameraSt4;
                let mount = if st4 {
                    "ST4".to_owned()
                } else {
                    mount
                        .map(|m| m.descriptor().id.clone())
                        .filter(|id| !id.is_empty())
                        .unwrap_or_else(|| "Mount".to_owned())
                };
                Some((camera, mount))
            }
        }
    }

    /// C# `CalibrationKeyNow`.
    fn calibration_key(&self) -> Option<CalibrationKey> {
        let keys = self.data.lock().keys.clone();
        if let Some(k) = keys {
            return Some(CalibrationKey::new(
                &self.profile_id,
                &k.camera_name,
                &k.mount_name,
                k.binning,
                k.focal_length_mm,
            ));
        }
        let (camera, mount) = self.names_now()?;
        let s = self.engine_settings_now(None).ok()?;
        Some(CalibrationKey::new(
            &self.profile_id,
            &camera,
            &mount,
            s.binning,
            s.focal_length_mm,
        ))
    }

    fn pulse_model_key(&self) -> PulseModelKey {
        let mount = self
            .data
            .lock()
            .keys
            .as_ref()
            .map(|k| k.mount_name.clone())
            .or_else(|| self.names_now().map(|n| n.1))
            .unwrap_or_else(|| "Mount".to_owned());
        PulseModelKey::new(self.profile_id.clone(), mount)
    }

    /// C# `LoadStoredCalibration`.
    fn load_stored_calibration(&self) -> Option<CalibrationData> {
        let key = self.calibration_key()?;
        let keys = self.data.lock().keys.clone()?;
        let optics = GuideOptics {
            focal_length_mm: keys.focal_length_mm,
            pixel_size_um: keys.pixel_size_um,
            binning: keys.binning,
        };
        let lookup = self.load_calibration_store().lookup(&key, &optics);
        if lookup.validity == CalibrationValidity::Valid {
            return lookup.calibration;
        }
        if lookup.validity != CalibrationValidity::NotFound {
            tracing::info!(
                "InternalGuider: stored calibration not used ({:?})",
                lookup.validity
            );
        }
        None
    }

    /// C# `PersistCalibration` (runs on the blocking pool).
    fn persist_calibration(&self, calibration: CalibrationData, dec_flip_required: bool) {
        let reuse = {
            let mut o = self.options.lock();
            if o.dec_flip_required != dec_flip_required {
                tracing::info!(
                    "InternalGuider: Dec-flip setting changed to {dec_flip_required} by the guider"
                );
                o.dec_flip_required = dec_flip_required;
            }
            o.reuse_calibration
        };
        let Some(key) = reuse.then(|| self.calibration_key()).flatten() else {
            return;
        };
        let _gate = self.store_gate.lock();
        let mut store = self.load_calibration_store();
        store.set(&key, calibration);
        match store.to_json() {
            Ok(json) => {
                if let Err(e) = store_file::write(&self.calibration_store_path(), &json) {
                    tracing::warn!("InternalGuider: could not save calibration: {e}");
                }
            }
            Err(e) => tracing::warn!("InternalGuider: could not save calibration: {e}"),
        }
    }

    fn forget_stored_calibration(&self) {
        let Some(key) = self.calibration_key() else {
            return;
        };
        let _gate = self.store_gate.lock();
        let mut store = self.load_calibration_store();
        if store.remove(&key) {
            match store.to_json() {
                Ok(json) => {
                    if let Err(e) = store_file::write(&self.calibration_store_path(), &json) {
                        tracing::warn!("InternalGuider: could not save calibrations: {e}");
                    }
                }
                Err(e) => tracing::warn!("InternalGuider: could not save calibrations: {e}"),
            }
        }
    }

    /// C# `PersistBacklash` (runs on the blocking pool).
    fn persist_backlash(&self, state: ferrosky_guide_engine::algorithms::BacklashState) {
        let key = self.pulse_model_key();
        let _gate = self.store_gate.lock();
        let mut store = self.load_backlash_store();
        store.set(&key, state);
        if let Err(e) = store_file::write(&self.backlash_store_path(), &store.to_json()) {
            tracing::warn!("InternalGuider: could not save the backlash pulse: {e}");
        }
    }

    // ---- ordered store queue ---------------------------------------------------------------

    /// Queues a store write; the jobs run in order on the blocking pool of `rt` (inline when
    /// there is no runtime).
    fn queue_store(
        self: &Arc<Self>,
        rt: Option<&Handle>,
        job: impl FnOnce(&Inner) + Send + 'static,
    ) {
        let start = {
            let mut q = self.store_queue.lock();
            q.jobs.push_back(Box::new(job));
            !std::mem::replace(&mut q.running, true)
        };
        if !start {
            return;
        }
        let rt = rt.cloned().or_else(|| Handle::try_current().ok());
        let inner = self.clone();
        match rt {
            Some(rt) => {
                rt.spawn_blocking(move || inner.drain_store_queue());
            }
            None => inner.drain_store_queue(),
        }
    }

    fn drain_store_queue(&self) {
        loop {
            let job = {
                let mut q = self.store_queue.lock();
                let Some(j) = q.jobs.pop_front() else {
                    q.running = false;
                    return;
                };
                j
            };
            job(self);
        }
    }

    fn store_queue_busy(&self) -> bool {
        let q = self.store_queue.lock();
        q.running || !q.jobs.is_empty()
    }

    // ---- periodic error, pulse model, play model -------------------------------------------

    /// C# `PeriodicErrorKeyNow`: the worm belongs to the mount, one curve per profile and mount.
    fn periodic_error_key(&self) -> PeriodicErrorKey {
        let k = self.pulse_model_key();
        PeriodicErrorKey {
            profile_id: k.profile_id,
            mount_name: k.mount_name,
        }
    }

    fn periodic_error_store_path(&self) -> PathBuf {
        self.guider_dir.join(PERIODIC_ERROR_STORE)
    }

    fn pulse_model_store_path(&self) -> PathBuf {
        self.guider_dir.join(PULSE_MODEL_STORE)
    }

    fn play_model_store_path(&self) -> PathBuf {
        self.guider_dir.join(PLAY_MODEL_STORE)
    }

    fn load_periodic_error_store(&self) -> PeriodicErrorStore {
        store_file::read(
            &self.periodic_error_store_path(),
            PeriodicErrorStore::from_json,
            PeriodicErrorStore::new,
            "periodic error store",
        )
    }

    fn save_periodic_error_store(&self, store: &PeriodicErrorStore) {
        match store.to_json() {
            Ok(json) => {
                if let Err(e) = store_file::write(&self.periodic_error_store_path(), &json) {
                    tracing::warn!("InternalGuider: could not save the periodic error: {e}");
                }
            }
            Err(e) => tracing::warn!("InternalGuider: could not save the periodic error: {e}"),
        }
    }

    fn load_pulse_model_store(&self) -> PulseModelStore {
        store_file::read(
            &self.pulse_model_store_path(),
            PulseModelStore::from_json,
            PulseModelStore::new,
            "pulse model store",
        )
    }

    fn load_play_model_store(&self) -> PlayModelStore {
        store_file::read(
            &self.play_model_store_path(),
            PlayModelStore::from_json,
            PlayModelStore::new,
            "backlash play model store",
        )
    }

    /// The stored periodic error of this mount (C# `RestoreStoredPeriodicError`, read part).
    fn stored_periodic_error(&self) -> Option<PeriodicErrorModel> {
        let model = self
            .load_periodic_error_store()
            .get(&self.periodic_error_key())
            .cloned();
        if let Some(m) = &model {
            tracing::info!(
                "InternalGuider: periodic error of this mount from {}: ±{:.1}″, period {:.1} s{}",
                m.learned_at.strftime("%Y-%m-%d"),
                m.amplitude_arcsec(),
                m.period_seconds,
                m.teeth
                    .map_or_else(String::new, |t| format!(" ({t} teeth)"))
            );
        }
        model
    }

    /// C# `PersistPeriodicError`.
    fn persist_periodic_error(&self, model: PeriodicErrorModel) {
        let _gate = self.store_gate.lock();
        let mut store = self.load_periodic_error_store();
        store.set(self.periodic_error_key(), model);
        self.save_periodic_error_store(&store);
    }

    /// C# `DiscardPeriodicError`: the stored curve's period no longer holds; delete it unless
    /// another curve was stored meanwhile.
    fn discard_periodic_error(&self, model: &PeriodicErrorModel) {
        let _gate = self.store_gate.lock();
        let mut store = self.load_periodic_error_store();
        let key = self.periodic_error_key();
        let same = store.get(&key).is_some_and(|stored| {
            (stored.period_seconds - model.period_seconds).abs()
                <= SAME_STORED_PERIOD_TOLERANCE * model.period_seconds
        });
        if same && store.remove(&key) {
            self.save_periodic_error_store(&store);
            tracing::info!(
                "InternalGuider: stored periodic error with period {:.1} s discarded: it no longer holds",
                model.period_seconds
            );
        }
    }

    /// C# `ForgetPeriodicError`, store part.
    fn forget_stored_periodic_error(&self) {
        let _gate = self.store_gate.lock();
        let mut store = self.load_periodic_error_store();
        if store.remove(&self.periodic_error_key()) {
            self.save_periodic_error_store(&store);
        }
        tracing::info!("InternalGuider: periodic error of this mount forgotten");
    }

    /// C# `ForgetPeriodicError`: the engine's curve and the stored one.
    fn forget_periodic_error(self: &Arc<Self>) {
        if let Some(s) = self.session() {
            s.with_engine(Guider::forget_periodic_error);
        }
        let rt = self.session().map(|s| s.rt.clone());
        self.queue_store(rt.as_ref(), Inner::forget_stored_periodic_error);
    }

    /// C# `PersistPulseModel`.
    fn persist_pulse_model(&self, state: PulseModelState) {
        let key = self.pulse_model_key();
        let _gate = self.store_gate.lock();
        let mut store = self.load_pulse_model_store();
        store.set(&key, state);
        match store.to_json() {
            Ok(json) => {
                if let Err(e) = store_file::write(&self.pulse_model_store_path(), &json) {
                    tracing::warn!("InternalGuider: could not save the pulse model: {e}");
                }
            }
            Err(e) => tracing::warn!("InternalGuider: could not save the pulse model: {e}"),
        }
    }

    /// C# `PersistPlayModel`.
    fn persist_play_model(&self, key: &PulseModelKey, state: PlayModelState) {
        let _gate = self.store_gate.lock();
        let mut store = self.load_play_model_store();
        store.set(key, state);
        match store.to_json() {
            Ok(json) => {
                if let Err(e) = store_file::write(&self.play_model_store_path(), &json) {
                    tracing::warn!("InternalGuider: could not save the backlash play model: {e}");
                }
            }
            Err(e) => tracing::warn!("InternalGuider: could not save the backlash play model: {e}"),
        }
    }

    /// C# `QueuePlayModel`: stores the learned play model unless one was stored within
    /// [`PLAY_MODEL_SAVE_INTERVAL`]; otherwise it waits for the next.
    fn queue_play_model(
        self: &Arc<Self>,
        rt: Option<&Handle>,
        t: Time,
        state: PlayModelState,
        values: PlayModelValues,
        in_use: bool,
    ) {
        let due = {
            let mut q = self.play_model.lock();
            q.pending = Some(PendingPlayModel {
                key: self.pulse_model_key(),
                state,
                values,
                in_use,
            });
            q.stored_at.is_none_or(|at| {
                t.duration_since(at)
                    >= jiff::SignedDuration::try_from(PLAY_MODEL_SAVE_INTERVAL).unwrap_or_default()
            })
        };
        if due {
            self.store_pending_play_model(rt, Some(t));
        }
    }

    /// C# `StorePendingPlayModel`: `now` is recorded as the last store when one is pending
    /// (`None` = the next learned model is stored at once).
    fn store_pending_play_model(self: &Arc<Self>, rt: Option<&Handle>, now: Option<Time>) {
        let pending = {
            let mut q = self.play_model.lock();
            let Some(p) = q.pending.take() else {
                return;
            };
            q.stored_at = now;
            p
        };
        // the guide log has every update (GuideLogBridge); the application log only the stored
        if pending.in_use {
            let v = &pending.values;
            tracing::info!(
                "InternalGuider: Dec backlash play model: full reversal {:.0} ms, shape {}, {} reversals, {:.1} take-ups learned",
                v.full_reversal_ms,
                v.shape,
                v.reversals,
                v.learned_windows
            );
        }
        self.queue_store(rt, move |i| {
            i.persist_play_model(&pending.key, pending.state);
        });
    }

    // ---- dismissed hints -------------------------------------------------------------------

    fn dismissed_hints_path(&self) -> PathBuf {
        self.guider_dir.join(DISMISSED_HINTS_FILE)
    }

    fn load_dismissed_hints_file(&self) -> BTreeMap<String, Vec<String>> {
        store_file::read(
            &self.dismissed_hints_path(),
            |s: &str| serde_json::from_str::<BTreeMap<String, Vec<String>>>(s),
            BTreeMap::new,
            "dismissed hints",
        )
    }

    /// The one-time hints dismissed for good in this profile (C# `options.DismissedHints`).
    fn dismissed_hints(&self) -> Vec<String> {
        self.load_dismissed_hints_file()
            .remove(&self.profile_id)
            .unwrap_or_default()
    }

    /// C# `OnHintPermanentlyDismissed` (`options.AddDismissedHint`).
    fn add_dismissed_hint(&self, id: &str) {
        let _gate = self.store_gate.lock();
        let mut all = self.load_dismissed_hints_file();
        let ids = all.entry(self.profile_id.clone()).or_default();
        if ids.iter().any(|x| x == id) {
            return;
        }
        ids.push(id.to_owned());
        let written = serde_json::to_string_pretty(&all)
            .map_err(std::io::Error::other)
            .and_then(|json| store_file::write(&self.dismissed_hints_path(), &json));
        if let Err(e) = written {
            tracing::warn!("InternalGuider: could not remember the dismissed hint {id}: {e}");
        }
    }

    // ---- incidents -------------------------------------------------------------------------

    /// C# `OnIncidentSaved`.
    fn on_incident_saved(&self, summary: &ferrosky_guide_engine::incidents::model::Incident) {
        #[allow(clippy::cast_precision_loss, reason = "a size in MB for a log line")]
        let mb = summary.size_bytes as f64 / 1e6;
        tracing::info!(
            "InternalGuider: incident {} saved ({:?}, {} frames, {mb:.1} MB, {:?})",
            summary.id,
            summary.kind,
            summary.frame_count,
            summary.end_reason
        );
        self.notify(GuiderNotification::Incident(Box::new(GuideIncidentEvent {
            action: GuideIncidentAction::Saved,
            id: summary.id.clone(),
            summary: Some(incident_mapping::to_summary(summary)),
        })));
    }

    /// C# `IncidentTagsNow`, fixed per session: profile, equipment and image scales (the guide
    /// pixel scale 0 = the engine fills in its own).
    fn incident_tags_now(&self, s: &Session) -> IncidentTags {
        IncidentTags {
            profile_id: Some(self.profile_id.clone()),
            profile_name: Some(self.profile_name.clone()).filter(|n| !n.is_empty()),
            guide_camera: Some(s.camera_name.clone()),
            mount: Some(s.mount_name.clone()),
            simulator: s.simulator.is_some(),
            pixel_scale: 0.0,
            imaging_scale: ferrosky_guide_engine::coach::CoachHost::imaging_scale(
                &*self.coach_host,
            ),
        }
    }

    /// C# `GetIncidents` (blocking).
    fn incident_list(&self) -> GuideIncidentList {
        let o = self.incidents.options();
        let usage = self.incidents.usage();
        GuideIncidentList {
            incidents: self
                .incidents
                .list()
                .iter()
                .map(incident_mapping::to_summary)
                .collect(),
            enabled: self.options.lock().incident_recorder,
            recording_id: self
                .session()
                .and_then(|s| s.engine.recording_incident_id()),
            used_bytes: usage.bytes,
            budget_bytes: o.budget_bytes,
            max_incidents: o.max_incidents,
            simulator_used_bytes: usage.simulator_bytes,
            simulator_budget_bytes: o.simulator_budget_bytes,
        }
    }

    /// C# `MarkIncident` (blocking: the engine's recorder runs under the guider's lock).
    fn mark_incident(&self, note: Option<&str>) -> Result<String, String> {
        let Some(s) = self.session() else {
            return Err("The internal guider is not connected".to_owned());
        };
        if !self.options.lock().incident_recorder {
            return Err("The incident recorder is turned off in the settings".to_owned());
        }
        let id = s.engine.mark_incident(note)?;
        tracing::info!(
            "InternalGuider: incident marked ({id}){}",
            note.filter(|n| !n.trim().is_empty())
                .map_or_else(String::new, |n| format!(": {n}"))
        );
        Ok(id)
    }

    /// C# `WriteIncidentArchive` and `ArchiveExtras` (blocking).
    fn write_incident_archive(&self, id: &str, out: &mut dyn std::io::Write) -> bool {
        if !self.incidents.exists(id) {
            return false;
        }
        let Some(incident) = self.incidents.get(id) else {
            return false;
        };
        let settings = incident_archive::settings_json(
            incident.settings_json.as_deref(),
            &descriptors(&self.options.lock()),
        );
        let sources = ArchiveSources {
            guide_log_directory: self.log_files.directory().to_path_buf(),
            app_log_directory: self.app_log_directory.clone(),
            latitude: self.site.map(|s| s.0),
            longitude: self.site.map(|s| s.1),
            home: std::env::home_dir().map(|h| h.to_string_lossy().into_owned()),
            zone: jiff::tz::TimeZone::system(),
        };
        let extras = incident_archive::extras(&incident, &settings, &sources);
        let ok = self.incidents.write_zip(id, out, &extras);
        if !ok {
            tracing::warn!("InternalGuider: incident {id} download failed");
        }
        ok
    }

    /// C# `SimulateFault`.
    fn simulate_fault(&self, value: &str) -> Result<(), String> {
        let Some(sim) = self.session().and_then(|s| s.simulator.clone()) else {
            return Err(
                "Connect the guider with the simulator as the guide source first".to_owned(),
            );
        };
        let fault = match value.trim().to_lowercase().as_str() {
            "clouds" => SimulatorFault::Clouds,
            "bump" => SimulatorFault::Bump,
            "mountstopsresponding" => SimulatorFault::MountStopsResponding,
            "camerafailure" => SimulatorFault::CameraFailure,
            "runaway" => SimulatorFault::Runaway,
            _ => return Err(format!("Unknown fault '{value}'")),
        };
        sim.inject_fault(fault);
        tracing::info!("InternalGuider: simulator fault {fault:?} injected");
        Ok(())
    }

    // ---- Guiding Coach ---------------------------------------------------------------------

    /// C# `GetCoachStatus`.
    fn coach_status(&self) -> CoachStatus {
        if let Some(s) = self.session() {
            return s.coach.status();
        }
        CoachStatus {
            phase: coach_phases::IDLE.to_owned(),
            current_exposure_seconds: self.options.lock().exposure_s,
            ..CoachStatus::default()
        }
    }

    /// C# `StartCoach`.
    fn start_coach(&self, options: Option<CoachOptions>) -> CoachStartResult {
        let Some(s) = self.session() else {
            return CoachStartResult {
                accepted: false,
                message: Some("The guider is not connected".to_owned()),
                message_code: Some(coach_codes::NOT_CONNECTED.to_owned()),
                message_parameters: ferrosky_guide_engine::core::param_value::ParamMap::new(),
                status: self.coach_status(),
            };
        };
        // in the guide runtime's context: the loops the session starts run on the guide thread
        let options = coach_mapping::from_dto(options);
        let r = s.with_engine(|_| s.coach.start(Some(options)));
        if r.accepted {
            tracing::info!(
                "InternalGuider: Guiding Coach session {} started ({})",
                r.status.session_id.as_deref().unwrap_or(""),
                r.status
                    .steps
                    .iter()
                    .map(|st| st.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        } else {
            tracing::info!(
                "InternalGuider: Guiding Coach start rejected: {} {}",
                r.message_code.as_deref().unwrap_or(""),
                r.message.as_deref().unwrap_or("")
            );
        }
        r
    }

    /// C# `ApplyCoachActions` (blocking: the host persists the changed report).
    fn apply_coach_actions(&self, ids: &[String]) -> Result<(), String> {
        let Some(s) = self.session() else {
            return Err("The guider is not connected".to_owned());
        };
        if ids.is_empty() {
            return Err("nothing to apply".to_owned());
        }
        s.coach.apply_actions(ids).inspect_err(|e| {
            tracing::warn!("InternalGuider: coach actions not applied: {e}");
        })
    }

    /// C# `GetCoachHistory` (blocking).
    fn coach_history(&self, max: usize) -> Vec<CoachReport> {
        match self.session() {
            Some(s) => s.coach.history(max),
            None => ferrosky_guide_engine::coach::CoachHost::load_reports(&*self.coach_host, max),
        }
    }

    // ---- guide log -------------------------------------------------------------------------

    /// C# `OpenGuideLog`: one log per night (noon to noon), appended on reconnect.
    fn open_guide_log(&self, s: &Session) {
        let night = guide_log_night(jiff::ZonedDateTime::now().datetime());
        let path = self.log_files.path_for_night(night);
        let file = fs::create_dir_all(self.log_files.directory())
            .and_then(|()| fs::OpenOptions::new().create(true).append(true).open(&path));
        let file = match file {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!("InternalGuider: could not open guide log: {e}");
                return;
            }
        };
        let log = Arc::new(GuidingLog::new(
            file,
            s.clock.clone(),
            Some(GuidingLogOptions {
                app_version: format!("Ferrosky Internal Guider {}", env!("CARGO_PKG_VERSION")),
                os_name: std::env::consts::OS.to_owned(),
                ..GuidingLogOptions::default()
            }),
        ));
        log.enable_logging();
        let ctx = GuideLogContext {
            equipment_profile: self.profile_name.clone(),
            camera_name: s.camera_name.clone(),
            mount_name: s.mount_name.clone(),
            sensor_width: s.camera.sensor_width(),
            sensor_height: s.camera.sensor_height(),
            pixel_size_um: s.camera.pixel_size_um(),
            dark_exposure_ms: None,
            defect_map_in_use: false,
        };
        let bridge = Arc::new(GuideLogBridge::new(
            log.clone(),
            s.mount_state.clone(),
            Arc::new(move || ctx.clone()),
        ));
        bridge.attach(&s.engine);
        tracing::info!("InternalGuider: guide log {}", path.display());
        *s.guide_log.lock() = Some(GuideLogSession { log, bridge, night });
    }

    /// C# `RollGuideLogOver`: a new night gets its own file when guiding starts.
    fn roll_guide_log_over(&self, s: &Session) {
        let night = guide_log_night(jiff::ZonedDateTime::now().datetime());
        let stale = s
            .guide_log
            .lock()
            .as_ref()
            .is_some_and(|g| g.night != night);
        if stale {
            s.close_guide_log();
            self.open_guide_log(s);
        }
    }

    // ---- connect / disconnect --------------------------------------------------------------

    /// C# `Connect`: serialised with disconnect; idempotent.
    async fn connect(self: &Arc<Self>, ct: &CancellationToken) -> Result<(), GuiderError> {
        let _serial = self.connect_lock.lock().await;
        if self.session().is_some() {
            return Ok(());
        }
        self.status.send_modify(|s| {
            s.state = GuiderState::Connecting;
            s.last_error = None;
        });
        let result = tokio::select! {
            () = ct.cancelled() => Err(GuiderError::Cancelled),
            r = self.connect_core() => r,
        };
        match result {
            Ok(session) => {
                *self.session.lock() = Some(session);
                let previous = self.status.borrow().state;
                self.status.send_modify(|s| {
                    s.state = GuiderState::Stopped;
                    s.connected = true;
                });
                self.notify(GuiderNotification::StateChanged {
                    state: GuiderState::Stopped,
                    previous,
                });
                Ok(())
            }
            Err(e) => {
                tracing::warn!("InternalGuider: connect failed: {e}");
                self.data.lock().keys = None;
                self.status.send_modify(|s| {
                    s.state = GuiderState::Disconnected;
                    s.connected = false;
                    s.last_error = Some(e.to_string());
                });
                Err(e)
            }
        }
    }

    /// C# `ConnectCoreAsync`.
    #[allow(
        clippy::too_many_lines,
        reason = "one step per adapter, as the C# method"
    )]
    async fn connect_core(self: &Arc<Self>) -> Result<Arc<Session>, GuiderError> {
        self.refresh_switches();
        let options = self.options.lock().clone();
        options::check_supported(&options).map_err(GuiderError::InvalidState)?;
        let mut settings = self.engine_settings_now(None)?;

        let mut simulator = None;
        let mut slot_camera = None;
        let mut uses_st4 = false;
        let clock: Arc<dyn Clock>;
        let camera: Arc<dyn CameraSource>;
        let output: Arc<dyn PulseOutput>;
        let mount_state: Arc<dyn MountState>;
        let (camera_name, mount_name);
        match &self.backend {
            Backend::Simulator {
                scenario,
                clock: virtual_clock,
            } => {
                let scenario = scenario
                    .as_deref()
                    .cloned()
                    .unwrap_or_else(|| options::simulator_scenario(&options.simulator_scenario));
                tracing::info!(
                    "InternalGuider: using the built-in simulator ({})",
                    scenario.name
                );
                let sim = Arc::new(match virtual_clock {
                    Some(vc) => Simulator::with_virtual_clock(scenario, vc.clone()),
                    None => Simulator::with_clock(scenario, Arc::new(SystemClock)),
                });
                settings.focal_length_mm = sim.scenario.camera.focal_length_mm;
                settings.pixel_size_um = sim.scenario.camera.pixel_size_um;
                clock = sim.clock.clone();
                camera = sim.camera.clone() as Arc<dyn CameraSource>;
                output = Arc::new(LoggedOutput {
                    inner: sim.mount.clone(),
                    log: self.pulse_log.clone(),
                });
                mount_state = sim.mount.clone() as Arc<dyn MountState>;
                camera_name = "Simulator".to_owned();
                mount_name = "Simulator".to_owned();
                simulator = Some(sim);
            }
            Backend::Equipment => {
                let (cam, mount, rotator) = self.equipment.lock().clone();
                let cam = cam.ok_or_else(|| {
                    GuiderError::Failed(
                        "No guide camera is selected. Choose it in the guide camera slot of the equipment."
                            .into(),
                    )
                })?;
                if !cam.is_connected() {
                    return Err(GuiderError::Failed(
                        "The guide camera is not connected. Connect it in the guide camera slot of the equipment."
                            .into(),
                    ));
                }
                let source = Arc::new(GuideCameraSource::new(cam.clone()));
                let lease = self.lease.lock().take();
                match lease {
                    Some(l) => source.acquire_with(l),
                    None => source.acquire(),
                }
                .map_err(|e| GuiderError::Failed(e.to_string()))?;
                uses_st4 = options.pulse_output == GuidePulseOutput::CameraSt4;
                output = if uses_st4 {
                    Arc::new(CameraSt4PulseOutput::with_log(
                        cam.clone(),
                        self.pulse_log.clone(),
                    )) as Arc<dyn PulseOutput>
                } else if let Some(m) = &mount {
                    Arc::new(MountPulseOutput::with_log(
                        m.clone(),
                        self.pulse_log.clone(),
                    ))
                } else {
                    Arc::new(NoMountOutput)
                };
                tracing::info!(
                    "InternalGuider: guide camera '{}': {}x{}, {} µm, {} bit",
                    source.name(),
                    source.sensor_width(),
                    source.sensor_height(),
                    source.pixel_size_um(),
                    source.bits_per_pixel()
                );
                let sw = self.switches.clone();
                let sw2 = self.switches.clone();
                let mount_options = MountStateOptions {
                    pause_when_slewing: Arc::new(move || {
                        sw.pause_when_slewing.load(Ordering::Relaxed)
                    }),
                    pause_when_tracking_off: Arc::new(move || {
                        sw2.pause_when_tracking_off.load(Ordering::Relaxed)
                    }),
                    mount_optional: uses_st4,
                    rotator_settle: self.rotator_settle,
                };
                clock = Arc::new(SystemClock);
                mount_state = Arc::new(FerroskyMountState::with_options(
                    mount.clone(),
                    rotator,
                    mount_options,
                    clock.clone(),
                ));
                if settings.focal_length_mm <= 0.0 {
                    tracing::warn!(
                        "InternalGuider: guide focal length is not set — arcsec values and calibration step use defaults"
                    );
                }
                camera_name =
                    GuideCameraSource::name_of(&cam).unwrap_or_else(|| "Guide camera".into());
                mount_name = if uses_st4 {
                    "ST4".to_owned()
                } else {
                    mount
                        .as_ref()
                        .map(|m| m.descriptor().id.clone())
                        .filter(|id| !id.is_empty())
                        .unwrap_or_else(|| "Mount".to_owned())
                };
                camera = source.clone() as Arc<dyn CameraSource>;
                slot_camera = Some(source);
            }
        }

        let camera_pixel_size = camera.pixel_size_um();
        let pixel_size_um = if settings.pixel_size_um > 0.0 {
            settings.pixel_size_um
        } else {
            camera_pixel_size
        };
        let pixel_scale = settings.pixel_scale(camera_pixel_size);
        let scale_known = settings.focal_length_mm > 0.0;
        let exposure_s = settings.exposure_ms / 1000.0;
        self.data.lock().keys = Some(SessionKeys {
            camera_name: camera_name.clone(),
            mount_name: mount_name.clone(),
            binning: settings.binning,
            focal_length_mm: settings.focal_length_mm,
            pixel_size_um,
        });

        let (rt, stop_tx) = match spawn_guide_thread().await {
            Ok(v) => v,
            Err(e) => {
                if let Some(c) = &slot_camera {
                    c.release();
                }
                return Err(e);
            }
        };
        let darks = Arc::new(DarkLibrary::new());
        let mut preprocessor = FramePreprocessor::new();
        preprocessor.darks = Some(darks.clone());
        preprocessor.noise_reduction = settings.noise_reduction;
        let engine = {
            let _enter = rt.enter();
            Arc::new(Guider::new(
                camera.clone(),
                output,
                mount_state.clone(),
                clock.clone(),
                settings,
                Some(preprocessor),
                None,
            ))
        };
        let weak: Weak<Self> = Arc::downgrade(self);
        let handle = rt.clone();
        engine.on_event(Arc::new(move |e: &GuiderEvent| {
            if let Some(inner) = weak.upgrade() {
                inner.on_engine_event(e, &handle);
            }
        }));
        let coach = GuidingCoach::new(engine.clone(), self.coach_host.clone());
        let session = Arc::new(Session {
            engine,
            rt,
            stop_thread: Mutex::new(Some(stop_tx)),
            loop_ct: CancellationToken::new(),
            camera,
            slot_camera,
            mount_state,
            clock,
            darks,
            simulator,
            uses_st4,
            camera_name,
            mount_name,
            guide_log: Mutex::new(None),
            coach,
        });
        let tags = self.incident_tags_now(&session);
        self.data.lock().incident_tags = Some(tags.clone());

        // darks, stored calibration, backlash, periodic error, pulse and play model, dismissed
        // hints and the incident store (warmed, then handed to the engine): file I/O off the
        // caller's worker
        let inner = self.clone();
        let s2 = session.clone();
        let restored = tokio::task::spawn_blocking(move || {
            inner.load_darks(&s2);
            let cal = inner
                .options
                .lock()
                .reuse_calibration
                .then(|| inner.load_stored_calibration())
                .flatten();
            let key = inner.pulse_model_key();
            let stored = Restored {
                backlash: inner.load_backlash_store().get(&key),
                periodic_error: inner.stored_periodic_error(),
                pulse_model: inner.load_pulse_model_store().get(&key).cloned(),
                play_model: inner.load_play_model_store().get(&key).cloned(),
                dismissed_hints: inner.dismissed_hints(),
            };
            let _ = inner.incidents.list();
            s2.engine.set_incident_store(
                Some(inner.incidents.clone()),
                Some(Box::new(move || tags.clone())),
            );
            (cal, stored)
        })
        .await
        .map_err(|e| GuiderError::Failed(format!("the guider stores could not be read: {e}")))?;
        let (calibration, stored) = restored;
        let calibrated = calibration.is_some();
        session.with_engine(|g| {
            if let Some(cal) = calibration {
                g.load_calibration(cal);
                tracing::info!("InternalGuider: restored calibration from a previous session");
            }
            g.restore_backlash(stored.backlash);
            g.restore_periodic_error(stored.periodic_error);
            g.restore_pulse_model(stored.pulse_model);
            g.restore_backlash_play_model(stored.play_model);
        });
        let hints: Arc<LiveHintAnalyser> = session.engine.live_hints();
        hints.set_suppressed(stored.dismissed_hints);
        let weak = Arc::downgrade(self);
        let rt = session.rt.clone();
        hints.on_permanently_dismissed(Arc::new(move |id: &str| {
            if let Some(inner) = weak.upgrade() {
                let id = id.to_owned();
                inner.queue_store(Some(&rt), move |i| i.add_dismissed_hint(&id));
            }
        }));

        if options.save_guide_log {
            self.open_guide_log(&session);
        }

        let camera_name = session.camera_name.clone();
        self.status.send_modify(|s| {
            s.camera_name = Some(camera_name);
            s.exposure_s = Some(exposure_s);
            s.pixel_scale_arcsec = scale_known.then_some(pixel_scale);
            s.calibrated = calibrated;
            s.frame_number = 0;
            s.settling = false;
            s.settle = None;
            s.star = None;
            s.lock_position = None;
        });
        Ok(session)
    }

    /// C# `DisconnectAsync`/`CleanupAsync`.
    async fn disconnect(self: &Arc<Self>) {
        let _serial = self.connect_lock.lock().await;
        self.stop_dark_build().await;
        let session = self.session.lock().take();
        if let Some(s) = session {
            if s.coach.is_running() {
                // let the session restore its temporary settings before the camera goes away
                let _ = s.coach.cancel();
                if tokio::time::timeout(COACH_CANCEL_TIMEOUT, s.coach.completion())
                    .await
                    .is_err()
                {
                    tracing::debug!("InternalGuider: the coach session did not end in time");
                }
            }
            s.stop_capture().await;
            // an incident still open is saved as stopped (its save event comes from the store)
            let engine = s.engine.clone();
            let _ =
                tokio::task::spawn_blocking(move || engine.set_incident_store(None, None)).await;
            if tokio::time::timeout(INCIDENT_FLUSH_TIMEOUT, s.engine.flush_incidents())
                .await
                .is_err()
            {
                tracing::debug!("InternalGuider: incidents not written yet");
            }
            // the store writes run on the session runtime's blocking pool, which ends with it
            let flushed = async {
                while self.store_queue_busy() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            if tokio::time::timeout(INCIDENT_FLUSH_TIMEOUT, flushed)
                .await
                .is_err()
            {
                tracing::warn!("InternalGuider: the guider stores were not written in time");
            }
            s.end();
        }
        // no more engine events: the last learned play model is stored, and the next session
        // stores its first at once
        let rt = Handle::current();
        self.store_pending_play_model(Some(&rt), None);
        self.play_model.lock().stored_at = None;
        {
            let mut d = self.data.lock();
            d.keys = None;
            d.incident_tags = None;
            d.dark_library.clear();
            d.calibration_step.clear();
            d.calibration_progress = 0.0;
            d.settle_status.clear();
        }
        let previous = self.status.borrow().state;
        self.status.send_modify(|s| {
            s.state = GuiderState::Disconnected;
            s.connected = false;
            s.settling = false;
            s.settle = None;
            s.star = None;
        });
        if previous != GuiderState::Disconnected {
            self.notify(GuiderNotification::StateChanged {
                state: GuiderState::Disconnected,
                previous,
            });
        }
    }

    /// C# `StopDarkBuildAsync`.
    async fn stop_dark_build(&self) {
        if let Some(ct) = self.dark_build_ct.lock().as_ref() {
            ct.cancel();
        }
        let start = Instant::now();
        while self.building_darks.load(Ordering::Acquire) {
            if start.elapsed() > DARK_BUILD_STOP_TIMEOUT {
                tracing::warn!(
                    "InternalGuider: the dark library build did not stop within {} s",
                    DARK_BUILD_STOP_TIMEOUT.as_secs()
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn resolve_auto_select(&self, found: bool) {
        if let Some(waiters) = self.auto_select.lock().take() {
            for w in waiters {
                let _ = w.send(found);
            }
        }
    }

    // ---- engine events ---------------------------------------------------------------------

    /// C# `OnEngineEvent`; runs on the guide loop and must not block.
    #[allow(clippy::too_many_lines, reason = "one arm per event, as the C# switch")]
    fn on_engine_event(self: &Arc<Self>, e: &GuiderEvent, rt: &Handle) {
        match e {
            GuiderEvent::GuideStep(s) => {
                if s.coach_measurement {
                    self.data.lock().last_processing_ms = s.timing.processing_ms;
                    return;
                }
                let (record, rms, rms_samples) = {
                    let mut d = self.data.lock();
                    let seq = d.next_seq;
                    d.next_seq += 1;
                    let record = step_record(seq, s);
                    d.last_processing_ms = s.timing.processing_ms;
                    d.steps.push_back(record.clone());
                    while d.steps.len() > MAX_STEPS {
                        d.steps.pop_front();
                    }
                    let n = d.steps.len();
                    let samples = n.min(STATUS_RMS_STEPS);
                    let rms = rms_of_steps(
                        d.steps.iter().skip(n - samples),
                        record
                            .pixel_scale_arcsec
                            .or_else(|| self.status.borrow().pixel_scale_arcsec),
                    );
                    (record, rms, u32::try_from(samples).unwrap_or(u32::MAX))
                };
                let frame = record.frame;
                let stars_used = record.stars_used;
                self.status.send_modify(|st| {
                    st.frame_number = frame;
                    st.stars_used = stars_used;
                    st.rms = rms;
                    st.rms_samples = rms_samples;
                    if record.pixel_scale_arcsec.is_some() {
                        st.pixel_scale_arcsec = record.pixel_scale_arcsec;
                    }
                    if s.lock_position.is_valid {
                        st.lock_position = Some(LockPosition {
                            x: s.lock_position.x,
                            y: s.lock_position.y,
                        });
                    }
                });
                self.notify(GuiderNotification::Step(record));
            }
            GuiderEvent::AppState {
                t, state, previous, ..
            } => {
                let state = state_of(*state);
                let previous = state_of(*previous);
                if state != GuiderState::Calibrating {
                    let mut d = self.data.lock();
                    d.calibration_step.clear();
                    d.calibration_progress = 0.0;
                }
                // guiding stopped, paused or lost its star: what the play model learned so far
                // is kept
                self.store_pending_play_model(Some(rt), Some(*t));
                self.status.send_modify(|st| {
                    st.state = state;
                    if !state.is_guiding() {
                        st.settling = false;
                        st.settle = None;
                    }
                });
                self.notify(GuiderNotification::StateChanged { state, previous });
            }
            GuiderEvent::Alert(a) => {
                let dto = alert(a);
                {
                    let mut d = self.data.lock();
                    d.alerts.push_back(dto.clone());
                    while d.alerts.len() > MAX_ALERTS {
                        d.alerts.pop_front();
                    }
                    if a.severity != GuideErrorSeverity::Info {
                        d.last_alert = Some(dto.clone());
                    }
                }
                let text = format!(
                    "Internal guider: {}{}. {}",
                    dto.title,
                    dto.detail
                        .as_deref()
                        .map_or_else(String::new, |d| format!(" ({d})")),
                    dto.fix.as_deref().unwrap_or("")
                );
                match a.severity {
                    GuideErrorSeverity::Critical => tracing::error!("{text}"),
                    GuideErrorSeverity::Warning => tracing::warn!("{text}"),
                    GuideErrorSeverity::Info => tracing::info!("{text}"),
                }
                if a.severity != GuideErrorSeverity::Info {
                    let title = dto.title.clone();
                    self.status.send_modify(|st| st.last_error = Some(title));
                }
                if a.code == GuideErrorCode::NoStarFound {
                    self.resolve_auto_select(false);
                }
                self.notify(GuiderNotification::Alert(dto));
            }
            GuiderEvent::StarSelected { x, y, .. } => {
                let (x, y) = (*x, *y);
                self.status
                    .send_modify(|st| st.lock_position = Some(LockPosition { x, y }));
                self.resolve_auto_select(true);
            }
            GuiderEvent::LockPositionSet { x, y, .. } => {
                let (x, y) = (*x, *y);
                self.status
                    .send_modify(|st| st.lock_position = Some(LockPosition { x, y }));
            }
            GuiderEvent::LockPositionLost { .. } => {
                self.status.send_modify(|st| st.lock_position = None);
            }
            GuiderEvent::StartCalibration { t, .. } => {
                {
                    let mut d = self.data.lock();
                    d.calibration_step = "Starting calibration".into();
                    d.calibration_progress = 0.0;
                }
                self.notify(GuiderNotification::CalibrationStarted { time: *t });
            }
            GuiderEvent::Calibrating(c) => {
                let step = if c.state.is_empty() {
                    format!("{} step {}", c.direction, c.step)
                } else {
                    c.state.clone()
                };
                {
                    let mut d = self.data.lock();
                    d.calibration_step = step;
                    d.calibration_progress = c.progress;
                }
                let direction = match c.direction.as_str() {
                    "West" => Some(crate::PulseDirection::West),
                    "East" => Some(crate::PulseDirection::East),
                    "North" | "Backlash" => Some(crate::PulseDirection::North),
                    "South" | "NudgeSouth" => Some(crate::PulseDirection::South),
                    _ => None,
                };
                if let Some(direction) = direction {
                    self.notify(GuiderNotification::CalibrationStep {
                        phase: c.direction.to_lowercase(),
                        point: CalibrationPoint {
                            direction,
                            step: u32::try_from(c.step).unwrap_or(0),
                            x: c.position.x,
                            y: c.position.y,
                        },
                    });
                }
            }
            GuiderEvent::CalibrationComplete { calibration, .. } => {
                {
                    let mut d = self.data.lock();
                    d.calibration_step = "Calibration complete".into();
                    d.calibration_progress = 1.0;
                }
                self.status.send_modify(|st| st.calibrated = true);
                let scale = self.status.borrow().pixel_scale_arcsec;
                let flip = self.options.lock().dec_flip_required;
                self.notify(GuiderNotification::CalibrationComplete(calibration_info(
                    calibration,
                    scale,
                    flip,
                )));
            }
            GuiderEvent::CalibrationFailed { reason, .. } => {
                self.data.lock().calibration_step = format!("Calibration failed: {reason}");
                self.notify(GuiderNotification::CalibrationFailed {
                    reason: reason.clone(),
                });
            }
            GuiderEvent::CalibrationUpdated {
                calibration,
                dec_flip_required,
                ..
            } => {
                let inner = self.clone();
                let (cal, flip) = (calibration.clone(), *dec_flip_required);
                rt.spawn_blocking(move || inner.persist_calibration(cal, flip));
            }
            GuiderEvent::BacklashPulseLearned { state, .. } => {
                tracing::info!(
                    "InternalGuider: Dec backlash compensation pulse {} ms (set {} ms)",
                    state.pulse_ms,
                    state.set_pulse_ms
                );
                let inner = self.clone();
                let state = *state;
                rt.spawn_blocking(move || inner.persist_backlash(state));
            }
            GuiderEvent::SettleBegin { t } => {
                {
                    let mut data = self.data.lock();
                    data.settle_status = "Settling".into();
                    data.settle_began = Some(*t);
                }
                self.status.send_modify(|st| st.settling = true);
                self.notify(GuiderNotification::SettleBegin { time: *t });
            }
            GuiderEvent::Settling {
                distance,
                time,
                settle_time,
                star_locked,
                ..
            } => {
                self.data.lock().settle_status =
                    format!("Settling: {distance:.2} px, {time:.0}/{settle_time:.0} s");
                let p = SettleProgress {
                    distance_px: *distance,
                    time_s: *time,
                    settle_time_s: *settle_time,
                    star_locked: *star_locked,
                };
                let p2 = p.clone();
                self.status.send_modify(|st| {
                    st.settling = true;
                    st.settle = Some(p2);
                });
                self.notify(GuiderNotification::SettleProgress(p));
            }
            GuiderEvent::SettleDone {
                status,
                error,
                total_frames,
                dropped_frames,
                t,
                ..
            } => {
                let ok = *status == 0;
                let began = {
                    let mut data = self.data.lock();
                    data.settle_status = if ok {
                        "Settled".into()
                    } else {
                        format!("Settle failed: {}", error.as_deref().unwrap_or(""))
                    };
                    data.settle_began.take()
                };
                self.status.send_modify(|st| {
                    st.settling = false;
                    st.settle = None;
                    if ok {
                        st.last_error = None;
                    }
                });
                self.notify(GuiderNotification::SettleDone(SettleReport {
                    success: ok,
                    error: error.clone(),
                    total_frames: u32::try_from(*total_frames).unwrap_or(0),
                    dropped_frames: u32::try_from(*dropped_frames).unwrap_or(0),
                    duration_s: began
                        .map_or(0.0, |began| t.duration_since(began).as_secs_f64().max(0.0)),
                }));
            }
            GuiderEvent::GuidingDithered { dx, dy, .. } => {
                self.notify(GuiderNotification::Dithered { dx: *dx, dy: *dy });
            }
            GuiderEvent::StarLost(sl) => {
                self.notify(GuiderNotification::StarLost(star_lost(sl)));
            }
            GuiderEvent::FrameReady {
                t,
                frame,
                stars,
                lock_position,
            } => {
                let stars: Vec<StarInfo> = stars.iter().map(star_info).collect();
                let primary = stars.iter().find(|s| s.is_primary).cloned();
                let number = u64::try_from(frame.frame_number).unwrap_or(0);
                {
                    let mut d = self.data.lock();
                    d.star_count = u32::try_from(stars.len()).unwrap_or(u32::MAX);
                    d.frame = Some(FrameEntry {
                        frame: frame.clone(),
                        stars,
                        lock: *lock_position,
                        pixels: None,
                    });
                }
                let lock = lock_position.is_valid.then_some(LockPosition {
                    x: lock_position.x,
                    y: lock_position.y,
                });
                self.status.send_modify(|st| {
                    st.frame_number = st.frame_number.max(number);
                    st.star = primary;
                    if lock.is_some() {
                        st.lock_position = lock;
                    }
                });
                self.notify(GuiderNotification::FrameAvailable {
                    frame: number,
                    time: *t,
                });
            }
            GuiderEvent::EngineFault {
                source,
                message,
                suppressed,
                details,
                fatal,
                ..
            } => {
                let what = details.as_deref().unwrap_or(message);
                if *fatal {
                    tracing::error!(
                        "InternalGuider: engine fault in {source}, the guider stopped: {what}"
                    );
                } else {
                    tracing::error!(
                        "InternalGuider: engine fault in {source}, guiding continues: {what} ({suppressed} more since the last report)"
                    );
                }
            }
            _ => self.on_m7_event(e, rt),
        }
    }

    /// The M7 arms of C# `OnEngineEvent`: coach, hints, notes, incidents and the learned
    /// periodic error, pulse and play model.
    fn on_m7_event(self: &Arc<Self>, e: &GuiderEvent, rt: &Handle) {
        let note = |time: Time,
                    source: &str,
                    axis: Option<String>,
                    kind: Option<String>,
                    message: &str| {
            GuiderNotification::Note(GuiderNote {
                time,
                source: source.to_owned(),
                axis,
                kind,
                message: message.to_owned(),
            })
        };
        match e {
            GuiderEvent::CoachStatus { status, .. } => {
                self.notify(GuiderNotification::Coach(status.clone()));
            }
            GuiderEvent::CoachHint { hint, .. } => {
                tracing::info!("InternalGuider: hint {}: {}", hint.code, hint.message);
                self.notify(GuiderNotification::Hint(hint.clone()));
            }
            GuiderEvent::AlgorithmNote {
                t,
                axis,
                kind,
                message,
            } => {
                tracing::debug!(
                    "InternalGuider: Predictive {axis:?} {}: {message}",
                    format!("{kind:?}").to_lowercase()
                );
                self.notify(note(
                    *t,
                    "predictive",
                    Some(format!("{axis:?}")),
                    Some(format!("{kind:?}")),
                    message,
                ));
            }
            GuiderEvent::DecDirectionNote {
                t, kind, message, ..
            } => {
                tracing::debug!(
                    "InternalGuider: Dec direction {}: {message}",
                    format!("{kind:?}").to_lowercase()
                );
                self.notify(note(
                    *t,
                    "decDirection",
                    None,
                    Some(format!("{kind:?}")),
                    message,
                ));
            }
            GuiderEvent::IncidentStarted { t, id, kind } => {
                tracing::info!("InternalGuider: recording incident {id}");
                let tags = self.data.lock().incident_tags.clone().unwrap_or_default();
                self.notify(GuiderNotification::Incident(Box::new(GuideIncidentEvent {
                    action: GuideIncidentAction::Started,
                    id: id.clone(),
                    summary: Some(incident_mapping::started(*t, id, *kind, &tags)),
                })));
            }
            GuiderEvent::PeriodicErrorModel { model, .. } => {
                let model = model.clone();
                self.queue_store(Some(rt), move |i| i.persist_periodic_error(model));
            }
            GuiderEvent::PeriodicErrorModelDiscarded { model, .. } => {
                let model = model.clone();
                self.queue_store(Some(rt), move |i| i.discard_periodic_error(&model));
            }
            GuiderEvent::PulseModelLearned { state, .. } => {
                let state = state.clone();
                self.queue_store(Some(rt), move |i| i.persist_pulse_model(state));
            }
            GuiderEvent::PulseModelUpdated { t, values } => {
                let text = pulse_model_text(*values);
                tracing::info!("InternalGuider: {text}");
                self.notify(note(*t, "pulseModel", None, None, &text));
            }
            GuiderEvent::DecPlayProbe { t, message, .. } => {
                tracing::info!("InternalGuider: {message}");
                self.notify(note(*t, "decPlayProbe", None, None, message));
            }
            GuiderEvent::BacklashPlayModelLearned {
                t,
                state,
                values,
                in_use,
            } => {
                self.queue_play_model(Some(rt), *t, state.clone(), values.clone(), *in_use);
            }
            // the store's own callbacks report saved and deleted incidents, also while
            // disconnected (C# subscribes to the store)
            _ => {}
        }
    }

    // ---- IGuider ---------------------------------------------------------------------------

    fn engine_state(s: &Session) -> EngineState {
        s.engine.state()
    }

    fn start_looping(&self) -> Result<(), GuiderError> {
        let s = self.require_session()?;
        self.refuse_while_building_darks()?;
        let ct = s.loop_ct.child_token();
        s.with_engine(|g| g.start_looping(ct));
        Ok(())
    }

    async fn stop_capture(&self) -> Result<(), GuiderError> {
        let s = self.require_session()?;
        s.stop_capture().await;
        Ok(())
    }

    /// C# `AutoSelectGuideStar`: single flight, completes on `StarSelected` or `NoStarFound`.
    async fn auto_select_star(&self) -> Result<(), GuiderError> {
        let s = self.require_session()?;
        let state = Self::engine_state(&s);
        if state.is_guiding_active() || state == EngineState::Calibrating {
            return Err(GuiderError::InvalidState(
                "a star can only be selected while looping".into(),
            ));
        }
        self.refuse_while_building_darks()?;
        let (tx, rx) = oneshot::channel();
        let start = {
            let mut a = self.auto_select.lock();
            let start = a.is_none();
            a.get_or_insert_with(Vec::new).push(tx);
            start
        };
        if start {
            s.with_engine(Guider::auto_select_star);
        }
        let settings = s.engine.settings();
        let attempts = f64::from(settings.auto_select_attempts.max(0) + 1);
        let timeout = Duration::from_secs_f64((settings.exposure_ms / 1000.0 * attempts).max(0.0))
            + AUTO_SELECT_TIMEOUT_MARGIN;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false) | Err(_)) => Err(GuiderError::Failed("No guide star was found.".into())),
            Err(_) => {
                // end the selection, so that the next call starts a new one
                self.resolve_auto_select(false);
                Err(GuiderError::Timeout("auto-select".into()))
            }
        }
    }

    /// C# `SelectGuideStar`.
    async fn select_star(&self, x: f64, y: f64) -> Result<StarSelection, GuiderError> {
        let s = self.require_session()?;
        self.refuse_while_building_darks()?;
        let exposure_ms = s.engine.settings().exposure_ms;
        let timeout = Duration::from_secs_f64((2.0 * exposure_ms / 1000.0).max(0.0))
            + AUTO_SELECT_TIMEOUT_MARGIN;
        let ct = s.loop_ct.child_token();
        let fut = {
            let _enter = s.rt.enter();
            s.engine.select_star(GuidePoint::new(x, y), ct.clone())
        };
        let Ok(res) = tokio::time::timeout(timeout, fut).await else {
            ct.cancel();
            return Err(GuiderError::Timeout(
                "No guide frame arrived in time.".into(),
            ));
        };
        if !res.success() {
            return Err(match res.error {
                StarSelectionError::NoStar => {
                    GuiderError::Failed("No star was found at that position.".into())
                }
                StarSelectionError::NearEdge => GuiderError::Failed(
                    "The star is too close to the edge of the frame.".into(),
                ),
                StarSelectionError::Busy => GuiderError::InvalidState(
                    "A guide star can only be selected while looping, not while guiding or calibrating."
                        .into(),
                ),
                StarSelectionError::NotLooping => {
                    GuiderError::InvalidState("Start looping exposures first.".into())
                }
                StarSelectionError::Cancelled | StarSelectionError::None => {
                    GuiderError::Cancelled
                }
            });
        }
        let star = res.primary;
        tracing::info!(
            "InternalGuider: guide star selected by hand at {:.1}, {:.1} (SNR {:.1}), {} secondary stars",
            star.position.x,
            star.position.y,
            star.snr,
            res.secondary_stars
        );
        Ok(StarSelection {
            star: StarInfo {
                x: star.position.x,
                y: star.position.y,
                snr: star.snr,
                mass: star.mass,
                hfd: star.hfd,
                is_primary: true,
                used: true,
                weight: 1.0,
                reject_reason: None,
            },
            secondary_stars: u32::try_from(res.secondary_stars).unwrap_or(0),
        })
    }

    /// The mount checks of C# `StartGuiding` (not for the simulator or ST4 output).
    fn check_mount(&self, s: &Session) -> Result<(), GuiderError> {
        if s.simulator.is_some() || s.uses_st4 {
            return Ok(());
        }
        let mount = self.equipment.lock().1.clone();
        let Some(m) = mount.filter(|m| m.is_connected()) else {
            return Err(GuiderError::InvalidState(
                "connect the mount before starting guiding".into(),
            ));
        };
        if m.state()
            .capabilities
            .as_ref()
            .is_some_and(|c| !c.can_pulse_guide)
        {
            return Err(GuiderError::Unsupported(
                "the mount driver does not support pulse guiding (use the camera ST4 guide output instead)"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Settle result of a start or dither (C# `StartGuiding`/`DitherCoreAsync` result handling):
    /// a settle timeout while still guiding counts as started (`success = false` in the report).
    fn settle_outcome(
        s: &Session,
        r: &SettleResult,
        started: Instant,
    ) -> Result<SettleReport, GuiderError> {
        if r.success {
            return Ok(report(r, started));
        }
        if r.code == GuideErrorCode::SettleTimeout && s.engine.state() == EngineState::Guiding {
            tracing::warn!("InternalGuider: guiding did not settle within the timeout");
            return Ok(report(r, started));
        }
        Err(GuiderError::Failed(
            r.error.clone().unwrap_or_else(|| "settling failed".into()),
        ))
    }

    /// C# `StartGuiding`.
    async fn start_guiding(
        &self,
        force_calibration: bool,
        settle: SettleSpec,
        ct: &CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        let s = self.require_session()?;
        self.refuse_while_building_darks()?;
        self.check_mount(&s)?;
        let started = Instant::now();
        let state = Self::engine_state(&s);
        if !force_calibration && state == EngineState::Guiding {
            // PHD2 parity: already guiding
            return Ok(SettleReport {
                success: true,
                ..SettleReport::default()
            });
        }
        if !force_calibration && state == EngineState::Calibrating {
            // a calibration started elsewhere: wait for it instead of restarting
            while Self::engine_state(&s) == EngineState::Calibrating {
                tokio::select! {
                    () = ct.cancelled() => return Err(GuiderError::Cancelled),
                    () = tokio::time::sleep(CALIBRATION_POLL_INTERVAL) => {}
                }
            }
            if Self::engine_state(&s) != EngineState::Guiding {
                return Err(GuiderError::Failed("the calibration did not finish".into()));
            }
            return Ok(SettleReport {
                success: true,
                duration_s: started.elapsed().as_secs_f64(),
                ..SettleReport::default()
            });
        }
        self.roll_guide_log_over(&s);
        let generation = self.start_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let params = settle_params(&settle);
        let fut = {
            let _enter = s.rt.enter();
            s.engine
                .start_guiding(params, force_calibration, ct.clone())
        };
        let r = tokio::select! {
            () = ct.cancelled() => None,
            r = fut => Some(r),
        };
        match r {
            Some(r) if !ct.is_cancelled() => Self::settle_outcome(&s, &r, started),
            _ => {
                // a newer start owns the guider now: stopping capture would end that one too
                if self.start_generation.load(Ordering::Acquire) == generation {
                    s.stop_capture().await;
                }
                Err(GuiderError::Cancelled)
            }
        }
    }

    /// C# `DitherCoreAsync`.
    async fn dither(
        &self,
        d: DitherSpec,
        ct: &CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        let s = self.require_session()?;
        let state = Self::engine_state(&s);
        if !matches!(
            state,
            EngineState::Guiding | EngineState::LostLock | EngineState::Reacquiring
        ) {
            tracing::warn!("InternalGuider: dither requested while not guiding");
            return Err(GuiderError::InvalidState("not guiding".into()));
        }
        let started = Instant::now();
        let params = settle_params(&d.settle);
        let fut = {
            let _enter = s.rt.enter();
            s.engine.dither(d.pixels, d.ra_only, params, ct.clone())
        };
        let r = tokio::select! {
            () = ct.cancelled() => return Err(GuiderError::Cancelled),
            r = fut => r,
        };
        Self::settle_outcome(&s, &r, started).inspect_err(|e| {
            tracing::warn!("InternalGuider: dither failed: {e}");
        })
    }

    fn set_paused(&self, paused: bool) -> Result<(), GuiderError> {
        let s = self.require_session()?;
        s.with_engine(|g| if paused { g.pause(false) } else { g.resume() });
        Ok(())
    }

    /// C# `ClearCalibration`: the engine's and the stored one.
    async fn clear_calibration(self: &Arc<Self>) -> Result<(), GuiderError> {
        if let Some(s) = self.session() {
            s.with_engine(Guider::clear_calibration);
        }
        self.status.send_modify(|st| st.calibrated = false);
        let inner = self.clone();
        tokio::task::spawn_blocking(move || inner.forget_stored_calibration())
            .await
            .map_err(|e| GuiderError::Failed(e.to_string()))
    }

    fn calibration(&self) -> Option<CalibrationInfo> {
        let s = self.session()?;
        let cal = s.engine.calibration()?;
        let scale = self.status.borrow().pixel_scale_arcsec;
        let flip = self.options.lock().dec_flip_required;
        Some(calibration_info(&cal, scale, flip))
    }

    fn latest_frame(&self) -> Option<GuideFrameSnapshot> {
        let mut d = self.data.lock();
        let e = d.frame.as_mut()?;
        let pixels = e
            .pixels
            .get_or_insert_with(|| Arc::from(e.frame.pixels.as_slice()))
            .clone();
        let f = &e.frame;
        Some(GuideFrameSnapshot {
            frame: u64::try_from(f.frame_number).unwrap_or(0),
            time: if f.start_time == Timestamp::default() {
                Timestamp::now()
            } else {
                f.start_time
            },
            width: u32::try_from(f.width).unwrap_or(0),
            height: u32::try_from(f.height).unwrap_or(0),
            bit_depth: u32::try_from(f.bits_per_pixel).unwrap_or(16),
            pixels,
            lock_position: e.lock.is_valid.then_some(LockPosition {
                x: e.lock.x,
                y: e.lock.y,
            }),
            stars: e.stars.clone(),
        })
    }

    // ---- IAdvancedGuider -------------------------------------------------------------------

    /// C# `GetStatus`.
    fn advanced_status(&self) -> AdvancedGuiderStatus {
        let base = self.status.borrow().clone();
        let session = self.session();
        let (stats, timing) = match &session {
            Some(s) => {
                let capturing = s.engine.state().is_capturing();
                (
                    s.engine.statistics(),
                    // the last cycles of a stopped loop are no frame rate any more
                    if capturing { s.engine.timing() } else { None },
                )
            }
            None => (None, None),
        };
        let m7 = session.as_ref().map(|s| {
            let g = &s.engine;
            let scale = g.pixel_scale();
            let (ra, dec) = g.with_algorithms(|ra, dec| {
                (algorithm_state(ra, scale), algorithm_state(dec, scale))
            });
            let drift = (g.settings().dec_guide_mode == DecGuideMode::Drift)
                .then(|| g.dec_direction())
                .flatten();
            M7Status {
                hints: g.active_hints(),
                coach_running: s.coach.is_running(),
                ra_algorithm_state: ra,
                dec_algorithm_state: dec,
                dec_drift: dec_drift_state(drift.as_ref(), scale),
                dec_backlash_pulse_ms: g.dec_backlash_pulse_ms(),
                dec_backlash: dec_backlash_state(g.backlash_play_model_status().as_ref()),
            }
        });
        let m7 = m7.unwrap_or_default();
        let d = self.data.lock();
        AdvancedGuiderStatus {
            base,
            last_processing_ms: d.last_processing_ms,
            timing: timing.as_ref().map(timing_info),
            star_count: d.star_count,
            calibration_step: (!d.calibration_step.is_empty()).then(|| d.calibration_step.clone()),
            calibration_progress: d.calibration_progress,
            window_stats: stats.as_ref().map(|s| stats_info(&s.window, s)),
            session_stats: stats.as_ref().map(|s| stats_info(&s.session, s)),
            last_alert: d.last_alert.clone(),
            settle_status: (!d.settle_status.is_empty()).then(|| d.settle_status.clone()),
            dark_library: (!d.dark_library.is_empty()).then(|| d.dark_library.clone()),
            dec_backlash_pulse_ms: m7.dec_backlash_pulse_ms,
            hints: m7.hints,
            coach_running: m7.coach_running,
            ra_algorithm_state: m7.ra_algorithm_state,
            dec_algorithm_state: m7.dec_algorithm_state,
            dec_drift: m7.dec_drift,
            dec_backlash: m7.dec_backlash,
        }
    }

    /// C# `TrySetSetting`; the actions `ForgetPeriodicError` and `SimulateFault` run here.
    fn try_set_setting(self: &Arc<Self>, name: &str, value: &str) -> Result<(), String> {
        let busy = self.session().is_some_and(|s| {
            let st = s.engine.state();
            st.is_guiding_active() || st == EngineState::Calibrating
        }) || self.building_darks.load(Ordering::Acquire);
        if busy && name.eq_ignore_ascii_case("Binning") {
            return Err("Stop guiding before changing the binning".into());
        }
        let def = {
            let mut o = self.options.lock();
            let mut changed = o.clone();
            let def = options::set(&mut changed, name, value)?;
            options::check_supported(&changed)?;
            *o = changed;
            def
        };
        match def.name {
            "ForgetPeriodicError" => {
                self.forget_periodic_error();
                return Ok(());
            }
            "SimulateFault" => return self.simulate_fault(value),
            "IncidentBudgetMb" => {
                let o = incident_store_options(&self.options.lock());
                self.incidents.set_options(o);
            }
            _ => {}
        }
        self.apply_settings_if_connected();
        if matches!(def.name, "UseDarkLibrary" | "Binning" | "Gain" | "Offset") {
            self.reload_darks_in_background();
        }
        if def.requires_reconnect && self.session().is_some() {
            tracing::info!(
                "InternalGuider: {} saved; reconnect the guider to apply",
                def.name
            );
        }
        Ok(())
    }

    /// C# `BuildDarkLibrary`.
    async fn build_dark_library(
        self: &Arc<Self>,
        min_exposure_s: f64,
        max_exposure_s: f64,
        frames_per_exposure: u32,
        ct: &CancellationToken,
    ) -> Result<(), GuiderError> {
        let s = self.require_session()?;
        if s.simulator.is_some() {
            return Err(GuiderError::Unsupported(
                "the simulator needs no dark library".into(),
            ));
        }
        let mut exposures: Vec<f64> = DARK_EXPOSURES
            .iter()
            .copied()
            .filter(|e| {
                *e >= min_exposure_s - DARK_EXPOSURE_TOLERANCE
                    && *e <= max_exposure_s + DARK_EXPOSURE_TOLERANCE
            })
            .collect();
        if exposures.is_empty() {
            exposures.push(DARK_EXPOSURES[0].max(min_exposure_s));
        }
        let frames = frames_per_exposure.clamp(1, MAX_DARK_FRAMES_PER_EXPOSURE);
        if s.engine.state().is_capturing()
            || self
                .building_darks
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Err(GuiderError::InvalidState(
                "stop guiding/looping before building a dark library".into(),
            ));
        }
        let build_ct = ct.child_token();
        *self.dark_build_ct.lock() = Some(build_ct.clone());
        let result = self.build_darks(&s, &exposures, frames, &build_ct).await;
        *self.dark_build_ct.lock() = None;
        self.building_darks.store(false, Ordering::Release);
        match &result {
            Ok(()) => tracing::info!(
                "InternalGuider: dark library built ({} exposures)",
                exposures.len()
            ),
            Err(e) => tracing::warn!("InternalGuider: dark library failed — {e}"),
        }
        result
    }

    async fn build_darks(
        self: &Arc<Self>,
        s: &Arc<Session>,
        exposures: &[f64],
        frames: u32,
        ct: &CancellationToken,
    ) -> Result<(), GuiderError> {
        let settings = s.engine.settings();
        let mut masters = Vec::with_capacity(exposures.len());
        for &e in exposures {
            let mut builder = MasterDarkBuilder::new();
            for i in 0..frames {
                if ct.is_cancelled() {
                    return Err(GuiderError::Cancelled);
                }
                tracing::debug!("InternalGuider: dark {e} s, frame {}/{frames}", i + 1);
                let req = CaptureRequest {
                    binning: settings.binning,
                    gain: settings.gain,
                    offset: settings.offset,
                    ..CaptureRequest::new(e * 1000.0)
                };
                let frame = s.camera.capture(req, ct).await.map_err(|err| {
                    if ct.is_cancelled() {
                        GuiderError::Cancelled
                    } else {
                        GuiderError::Failed(err.to_string())
                    }
                })?;
                builder
                    .add(&frame)
                    .map_err(|err| GuiderError::Failed(err.to_string()))?;
            }
            let mut master = builder
                .build()
                .map_err(|err| GuiderError::Failed(err.to_string()))?;
            master.exposure_ms = e * 1000.0;
            master.binning = settings.binning;
            masters.push(master);
        }
        let path = self.dark_files.native_path(
            &s.camera_name,
            s.camera.sensor_width(),
            s.camera.sensor_height(),
            settings.binning,
        );
        let (gain, offset) = (settings.gain, settings.offset);
        let inner = self.clone();
        let s2 = s.clone();
        tokio::task::spawn_blocking(move || {
            DarkLibraryFiles::save(&path, &masters, gain, offset)?;
            inner.load_darks(&s2);
            Ok::<(), std::io::Error>(())
        })
        .await
        .map_err(|e| GuiderError::Failed(e.to_string()))?
        .map_err(|e| GuiderError::Failed(format!("the dark library could not be saved: {e}")))
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(s) = self.session.get_mut().take() {
            s.end();
        }
    }
}

impl HostGuider for InternalGuider {
    fn source(&self) -> GuiderSource {
        self.inner.source
    }

    fn status(&self) -> watch::Receiver<GuiderStatus> {
        self.inner.status.subscribe()
    }

    fn notifications(&self) -> broadcast::Receiver<GuiderNotification> {
        self.inner.notes.subscribe()
    }

    /// Claims the guide camera (its capture block) and builds the engine session.
    fn connect<'a>(&'a self, ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), GuiderError>> {
        Box::pin(self.inner.connect(ct))
    }

    /// Stops the loop, closes the guide log and releases the guide camera (it stays connected).
    fn disconnect(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async move {
            self.inner.disconnect().await;
            Ok(())
        })
    }

    fn start_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        let r = self.inner.start_looping();
        Box::pin(std::future::ready(r))
    }

    /// Stops all exposures (an idle guider succeeds too).
    fn stop_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.inner.stop_capture())
    }

    fn auto_select_star(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.inner.auto_select_star())
    }

    fn select_star(&self, x: f64, y: f64) -> BoxFuture<'_, Result<StarSelection, GuiderError>> {
        Box::pin(self.inner.select_star(x, y))
    }

    fn start_guiding<'a>(
        &'a self,
        force_calibration: bool,
        settle: SettleSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        Box::pin(self.inner.start_guiding(force_calibration, settle, ct))
    }

    /// Stops guiding and the exposures (NINA `StopGuiding`).
    fn stop_guiding(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.inner.stop_capture())
    }

    fn set_paused(&self, paused: bool) -> BoxFuture<'_, Result<(), GuiderError>> {
        let r = self.inner.set_paused(paused);
        Box::pin(std::future::ready(r))
    }

    fn dither<'a>(
        &'a self,
        d: DitherSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        Box::pin(self.inner.dither(d, ct))
    }

    fn clear_calibration(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.inner.clear_calibration())
    }

    fn calibration(&self) -> Option<CalibrationInfo> {
        self.inner.calibration()
    }

    fn steps_after(&self, seq: u64, limit: usize) -> Vec<GuideStepRecord> {
        self.inner
            .data
            .lock()
            .steps
            .iter()
            .filter(|r| r.seq > seq)
            .take(limit)
            .cloned()
            .collect()
    }

    fn rms_window(&self, from: Timestamp, to: Timestamp) -> Option<RmsMeta> {
        let scale = self.inner.status.borrow().pixel_scale_arcsec;
        let d = self.inner.data.lock();
        rms_of_steps(
            d.steps.iter().filter(|r| r.time >= from && r.time <= to),
            scale,
        )
    }

    fn latest_frame(&self) -> Option<GuideFrameSnapshot> {
        self.inner.latest_frame()
    }

    fn advanced(&self) -> Option<&dyn AdvancedGuider> {
        Some(self)
    }

    fn coach(&self) -> Option<&dyn GuidingCoachApi> {
        Some(self)
    }

    fn incident_recorder(&self) -> Option<&dyn GuideIncidentRecorder> {
        Some(self)
    }
}

/// Runs blocking store work on the blocking pool; a failed task yields the default.
async fn blocking<T: Default + Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.unwrap_or_default()
}

impl GuidingCoachApi for InternalGuider {
    fn start_coach(&self, options: Option<CoachOptions>) -> CoachStartResult {
        self.inner.start_coach(options)
    }

    fn skip_coach_step(&self) -> bool {
        self.inner.session().is_some_and(|s| s.coach.skip_step())
    }

    fn cancel_coach(&self) -> bool {
        self.inner.session().is_some_and(|s| s.coach.cancel())
    }

    fn coach_status(&self) -> CoachStatus {
        self.inner.coach_status()
    }

    fn apply_coach_actions<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<(), String>> {
        let inner = self.inner.clone();
        let ids = ids.to_vec();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || inner.apply_coach_actions(&ids))
                .await
                .map_err(|e| e.to_string())?
        })
    }

    fn coach_history(&self, max_count: usize) -> BoxFuture<'_, Vec<CoachReport>> {
        let inner = self.inner.clone();
        Box::pin(blocking(move || inner.coach_history(max_count)))
    }

    fn dismiss_hint(&self, id: &str) -> bool {
        self.inner
            .session()
            .is_some_and(|s| s.engine.dismiss_hint(id))
    }
}

impl GuideIncidentRecorder for InternalGuider {
    fn incidents(&self) -> BoxFuture<'_, GuideIncidentList> {
        let inner = self.inner.clone();
        Box::pin(blocking(move || inner.incident_list()))
    }

    fn incident<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Option<GuideIncident>> {
        let store = self.inner.incidents.clone();
        let id = id.to_owned();
        Box::pin(blocking(move || {
            store.get(&id).as_ref().map(incident_mapping::to_dto)
        }))
    }

    fn incident_image<'a>(
        &'a self,
        id: &'a str,
        kind: &'a str,
        frame: i64,
    ) -> BoxFuture<'a, Option<GuideIncidentImage>> {
        let store = self.inner.incidents.clone();
        let id = id.to_owned();
        let kind = incident_mapping::image_kind(Some(kind));
        Box::pin(blocking(move || {
            store
                .read_image(&id, kind?, frame)
                .as_ref()
                .map(incident_mapping::image)
        }))
    }

    fn incident_crops<'a>(
        &'a self,
        id: &'a str,
        frame: i64,
    ) -> BoxFuture<'a, Vec<GuideIncidentImage>> {
        let store = self.inner.incidents.clone();
        let id = id.to_owned();
        Box::pin(blocking(move || {
            store
                .read_crops(&id, frame)
                .iter()
                .map(incident_mapping::image)
                .collect()
        }))
    }

    fn set_incident_kept<'a>(&'a self, id: &'a str, kept: bool) -> BoxFuture<'a, bool> {
        let store = self.inner.incidents.clone();
        let id = id.to_owned();
        Box::pin(blocking(move || store.set_kept(&id, kept).is_some()))
    }

    fn delete_incident<'a>(&'a self, id: &'a str) -> BoxFuture<'a, bool> {
        let store = self.inner.incidents.clone();
        let id = id.to_owned();
        Box::pin(blocking(move || {
            let deleted = store.delete(&id);
            if deleted {
                tracing::info!("InternalGuider: incident {id} deleted");
            }
            deleted
        }))
    }

    fn delete_all_incidents(&self) -> BoxFuture<'_, usize> {
        let store = self.inner.incidents.clone();
        Box::pin(blocking(move || {
            let n = store.delete_all_not_kept();
            tracing::info!("InternalGuider: {n} incidents deleted");
            n
        }))
    }

    fn mark_incident<'a>(&'a self, note: Option<&'a str>) -> BoxFuture<'a, Result<String, String>> {
        let inner = self.inner.clone();
        let note = note.map(str::to_owned);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || inner.mark_incident(note.as_deref()))
                .await
                .map_err(|e| e.to_string())?
        })
    }

    fn write_incident_archive<'a>(
        &'a self,
        id: &'a str,
        mut out: Box<dyn std::io::Write + Send>,
    ) -> BoxFuture<'a, bool> {
        let inner = self.inner.clone();
        let id = id.to_owned();
        Box::pin(blocking(move || {
            inner.write_incident_archive(&id, &mut out)
        }))
    }
}

impl AdvancedGuider for InternalGuider {
    fn advanced_status(&self) -> AdvancedGuiderStatus {
        self.inner.advanced_status()
    }

    fn recent_steps(&self, max_count: usize) -> Vec<GuideStepRecord> {
        let d = self.inner.data.lock();
        d.steps
            .iter()
            .skip(d.steps.len().saturating_sub(max_count))
            .cloned()
            .collect()
    }

    fn recent_alerts(&self, max_count: usize) -> Vec<GuiderAlert> {
        let d = self.inner.data.lock();
        d.alerts
            .iter()
            .skip(d.alerts.len().saturating_sub(max_count))
            .cloned()
            .collect()
    }

    fn settings(&self) -> Vec<GuiderSettingDescriptor> {
        descriptors(&self.inner.options.lock())
    }

    fn try_set_setting(&self, name: &str, value: &str) -> Result<(), String> {
        self.inner.try_set_setting(name, value)
    }

    fn build_dark_library<'a>(
        &'a self,
        min_exposure_s: f64,
        max_exposure_s: f64,
        frames_per_exposure: u32,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), GuiderError>> {
        Box::pin(self.inner.build_dark_library(
            min_exposure_s,
            max_exposure_s,
            frames_per_exposure,
            ct,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guider(dir: &std::path::Path) -> InternalGuider {
        let mut cfg = InternalGuiderConfig::new(dir, "profile-1");
        cfg.phd2_dark_directories = Some(Vec::new());
        InternalGuider::new(cfg)
    }

    #[tokio::test]
    async fn disconnected_guider_refuses_commands() {
        let dir = tempfile::tempdir().unwrap();
        let g = guider(dir.path());
        assert_eq!(g.source(), GuiderSource::Internal);
        assert_eq!(g.status().borrow().state, GuiderState::Disconnected);
        assert_eq!(g.start_looping().await, Err(GuiderError::NotConnected));
        assert_eq!(g.auto_select_star().await, Err(GuiderError::NotConnected));
        let ct = CancellationToken::new();
        assert!(matches!(
            g.start_guiding(false, SettleSpec::default(), &ct).await,
            Err(GuiderError::NotConnected)
        ));
        assert!(g.calibration().is_none());
        assert!(g.latest_frame().is_none());
        assert_eq!(g.steps_after(0, 10).len(), 0);
        assert!(g.rms_window(Timestamp::MIN, Timestamp::MAX).is_none());
        assert!(g.disconnect().await.is_ok());
        assert!(g.clear_calibration().await.is_ok());
        assert!(g.advanced().is_some());
    }

    #[tokio::test]
    async fn connect_without_a_guide_camera_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let g = guider(dir.path());
        let ct = CancellationToken::new();
        let e = g.connect(&ct).await.unwrap_err();
        assert!(matches!(e, GuiderError::Failed(m) if m.contains("No guide camera")));
        let st = g.status().borrow().clone();
        assert_eq!(st.state, GuiderState::Disconnected);
        assert!(st.last_error.is_some());
    }

    #[test]
    fn settings_round_trip_through_the_advanced_api() {
        let dir = tempfile::tempdir().unwrap();
        let g = guider(dir.path());
        g.try_set_setting("ExposureSeconds", "2").unwrap();
        assert!((g.options().exposure_s - 2.0).abs() < 1e-12);
        assert_eq!(g.status().borrow().exposure_s, Some(2.0));
        assert!(g.try_set_setting("RaAlgorithm", "ResistSwitch").is_err());
        let s = g.settings();
        assert_eq!(
            s.iter()
                .find(|d| d.name == "ExposureSeconds")
                .unwrap()
                .value,
            "2"
        );
        let mut o = g.options();
        o.ra.algorithm = ferrosky_profile::settings::GuideAlgorithmChoice::ResistSwitch;
        assert!(g.set_options(o).is_err());
    }

    #[test]
    fn steps_feed_the_ring_and_the_rms_window() {
        let dir = tempfile::tempdir().unwrap();
        let g = guider(dir.path());
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let t0 = Timestamp::from_second(1_768_507_200).unwrap();
        for i in 0..5_i64 {
            let mut s = ferrosky_guide_engine::guiding::GuideStepEvent::new(
                t0 + jiff::SignedDuration::from_secs(i),
            );
            s.frame = i + 1;
            s.ra_distance_raw = if i % 2 == 0 { 1.0 } else { -1.0 };
            s.pixel_scale = 2.0;
            g.inner
                .on_engine_event(&GuiderEvent::GuideStep(s), rt.handle());
        }
        let steps = g.steps_after(2, 10);
        assert_eq!(steps.iter().map(|s| s.seq).collect::<Vec<_>>(), [3, 4, 5]);
        assert_eq!(g.recent_steps(2).len(), 2);
        let rms = g
            .rms_window(t0, t0 + jiff::SignedDuration::from_secs(3))
            .unwrap();
        assert!((rms.ra_px - 1.0).abs() < 1e-9);
        assert!((rms.ra_arcsec - 2.0).abs() < 1e-9);
        let st = g.status().borrow().clone();
        assert_eq!(st.frame_number, 5);
        assert!(st.rms.is_some());
        assert_eq!(st.pixel_scale_arcsec, Some(2.0));
    }
}

/// Ports of the C# plugin tests of the M7 host regions.
#[cfg(test)]
mod m7_tests {
    // Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/MyGuider/Internal/IncidentPluginTests.cs
    // Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/MyGuider/Internal/PeriodicErrorPluginTests.cs
    // Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/MyGuider/Internal/PlayModelPluginTests.cs
    use std::io::{Read as _, Write};

    use ferrosky_guide_engine::incidents::model::IncidentKind;
    use jiff::SignedDuration;

    use super::*;
    use crate::internal::incident_mapping::samples;

    const PROFILE: &str = "profile-1";

    fn guider(dir: &std::path::Path) -> InternalGuider {
        let mut cfg = InternalGuiderConfig::new(dir, PROFILE);
        cfg.phd2_dark_directories = Some(Vec::new());
        InternalGuider::new(cfg)
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    }

    /// A disconnected guider without a guide camera stores under the mount name `Mount`.
    fn key() -> PulseModelKey {
        PulseModelKey::new(PROFILE, "Mount")
    }

    fn pe_key() -> PeriodicErrorKey {
        PeriodicErrorKey {
            profile_id: PROFILE.into(),
            mount_name: "Mount".into(),
        }
    }

    fn model(period_seconds: f64) -> PeriodicErrorModel {
        PeriodicErrorModel {
            period_seconds,
            sin: vec![1.5, 0.2, 0.1],
            cos: vec![0.3, 0.1, 0.05],
            cycles: 6.0,
            learned_at: "2026-09-26T22:00:00Z".parse().unwrap(),
            ..PeriodicErrorModel::default()
        }
    }

    fn store_models(dir: &std::path::Path, entries: &[(PeriodicErrorKey, PeriodicErrorModel)]) {
        let mut store = PeriodicErrorStore::new();
        for (k, m) in entries {
            store.set(k.clone(), m.clone());
        }
        fs::write(dir.join(PERIODIC_ERROR_STORE), store.to_json().unwrap()).unwrap();
    }

    fn stored_models(dir: &std::path::Path) -> PeriodicErrorStore {
        PeriodicErrorStore::from_json(&fs::read_to_string(dir.join(PERIODIC_ERROR_STORE)).unwrap())
            .unwrap()
    }

    fn event(g: &InternalGuider, rt: &tokio::runtime::Runtime, e: &GuiderEvent) {
        g.inner.on_engine_event(e, rt.handle());
        rt.block_on(g.flush_stores());
    }

    fn discard(g: &InternalGuider, rt: &tokio::runtime::Runtime, period: f64) {
        event(
            g,
            rt,
            &GuiderEvent::PeriodicErrorModelDiscarded {
                t: Time::now(),
                model: model(period),
            },
        );
    }

    #[test]
    fn a_discarded_curve_is_deleted_from_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let g = guider(dir.path());
        let other_profile = PeriodicErrorKey {
            profile_id: "other".into(),
            ..pe_key()
        };
        let other_mount = PeriodicErrorKey {
            mount_name: "AZ-GTi".into(),
            ..pe_key()
        };
        store_models(
            dir.path(),
            &[
                (pe_key(), model(478.7)),
                (other_profile.clone(), model(478.7)),
                (other_mount.clone(), model(478.7)),
            ],
        );
        discard(&g, &rt, 478.7);
        let stored = stored_models(dir.path());
        assert!(
            stored.get(&pe_key()).is_none(),
            "the discarded curve is deleted"
        );
        assert_eq!(stored.len(), 2);
        assert_eq!(stored.get(&other_profile), Some(&model(478.7)));
        assert_eq!(stored.get(&other_mount), Some(&model(478.7)));
    }

    #[test]
    fn a_curve_stored_since_with_another_period_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let g = guider(dir.path());
        store_models(dir.path(), &[(pe_key(), model(700.0))]);
        let before = fs::read_to_string(dir.path().join(PERIODIC_ERROR_STORE)).unwrap();
        discard(&g, &rt, 478.7);
        assert_eq!(
            fs::read_to_string(dir.path().join(PERIODIC_ERROR_STORE)).unwrap(),
            before
        );
    }

    #[test]
    fn the_curves_of_other_profiles_and_mounts_are_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let g = guider(dir.path());
        store_models(
            dir.path(),
            &[
                (
                    PeriodicErrorKey {
                        profile_id: "other".into(),
                        ..pe_key()
                    },
                    model(478.7),
                ),
                (
                    PeriodicErrorKey {
                        mount_name: "AZ-GTi".into(),
                        ..pe_key()
                    },
                    model(478.7),
                ),
            ],
        );
        let before = fs::read_to_string(dir.path().join(PERIODIC_ERROR_STORE)).unwrap();
        discard(&g, &rt, 478.7);
        assert_eq!(
            fs::read_to_string(dir.path().join(PERIODIC_ERROR_STORE)).unwrap(),
            before
        );
    }

    #[test]
    fn an_unreadable_store_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let g = guider(dir.path());
        fs::write(dir.path().join(PERIODIC_ERROR_STORE), "{ not json").unwrap();
        discard(&g, &rt, 478.7);
        let aside: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("periodic-error.json.unreadable-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(fs::read_to_string(aside[0].path()).unwrap(), "{ not json");
    }

    #[test]
    fn learned_curves_are_stored_and_forget_removes_them() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let g = guider(dir.path());
        event(
            &g,
            &rt,
            &GuiderEvent::PeriodicErrorModel {
                t: Time::now(),
                model: model(478.7),
            },
        );
        assert_eq!(
            stored_models(dir.path()).get(&pe_key()),
            Some(&model(478.7))
        );
        rt.block_on(async {
            g.try_set_setting("ForgetPeriodicError", "true").unwrap();
            g.flush_stores().await;
        });
        assert!(stored_models(dir.path()).get(&pe_key()).is_none());
        assert_eq!(
            options::get(&g.options(), "ForgetPeriodicError").as_deref(),
            Some(""),
            "an action stores nothing"
        );
    }

    fn t0() -> Time {
        "2026-10-19T22:00:00Z".parse().unwrap()
    }

    fn learned(at: Time, windows: f64) -> GuiderEvent {
        GuiderEvent::BacklashPlayModelLearned {
            t: at,
            state: PlayModelState {
                learned_at: at,
                calibrated_weights: None,
                log_posterior: vec![0.0, -1.0, -2.0],
                learned_windows: windows,
            },
            values: PlayModelValues {
                full_reversal_ms: 1200.0,
                slack_north_ms: 600.0,
                slack_south_ms: 600.0,
                engaged: Some(ferrosky_guide_engine::core::GuideDirection::North),
                state_known: true,
                shape: "hard".into(),
                noise_sigma_px: 0.2,
                reversals: 3,
                held_moves: 0,
                learned_windows: windows,
                last_compensation_ms: 0,
                shape_from_calibration: false,
            },
            in_use: true,
        }
    }

    fn stored_windows(dir: &std::path::Path) -> Option<f64> {
        let path = dir.join(PLAY_MODEL_STORE);
        path.exists().then(|| {
            PlayModelStore::from_json(&fs::read_to_string(path).unwrap())
                .unwrap()
                .get(&key())
                .map(|s| s.learned_windows)
        })?
    }

    fn secs(s: i64) -> SignedDuration {
        SignedDuration::from_secs(s)
    }

    #[test]
    fn learned_play_models_are_stored_at_most_once_per_interval() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let g = guider(dir.path());
        event(&g, &rt, &learned(t0(), 1.0));
        assert_eq!(
            stored_windows(dir.path()),
            Some(1.0),
            "the first is stored at once"
        );
        event(&g, &rt, &learned(t0() + secs(10), 2.0));
        event(&g, &rt, &learned(t0() + secs(30), 3.0));
        assert_eq!(
            stored_windows(dir.path()),
            Some(1.0),
            "not within the interval"
        );
        event(&g, &rt, &learned(t0() + secs(60), 4.0));
        assert_eq!(
            stored_windows(dir.path()),
            Some(4.0),
            "once the interval has passed"
        );
    }

    fn app_state(at: Time, state: EngineState, previous: EngineState) -> GuiderEvent {
        GuiderEvent::AppState {
            t: at,
            state,
            previous,
        }
    }

    #[test]
    fn a_state_change_stores_the_pending_play_model() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let g = guider(dir.path());
        event(&g, &rt, &learned(t0(), 1.0));
        event(&g, &rt, &learned(t0() + secs(20), 2.0));
        assert_eq!(stored_windows(dir.path()), Some(1.0));
        event(
            &g,
            &rt,
            &app_state(t0() + secs(25), EngineState::Stopped, EngineState::Guiding),
        );
        assert_eq!(
            stored_windows(dir.path()),
            Some(2.0),
            "stopping keeps what was learned"
        );
    }

    #[test]
    fn a_state_change_without_a_pending_model_does_not_delay_the_next_store() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let g = guider(dir.path());
        event(&g, &rt, &learned(t0(), 1.0));
        event(
            &g,
            &rt,
            &app_state(
                t0() + secs(50),
                EngineState::Guiding,
                EngineState::Calibrating,
            ),
        );
        event(&g, &rt, &learned(t0() + secs(60), 2.0));
        assert_eq!(stored_windows(dir.path()), Some(2.0));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn faults_need_the_connected_simulator() {
        let dir = tempfile::tempdir().unwrap();
        let g = guider(dir.path());
        let e = g.try_set_setting("SimulateFault", "Clouds").unwrap_err();
        assert!(e.contains("simulator"), "{e}");
        assert!(g.try_set_setting("SimulateFault", "Earthquake").is_err());
    }

    fn save_samples(dir: &std::path::Path) -> (String, String) {
        let store = IncidentStore::new(
            dir.join(INCIDENT_DIRECTORY),
            IncidentStoreOptions::default(),
            None,
        );
        let a = store.reserve_id(samples::t0(), IncidentKind::StarLost);
        store
            .save(samples::incident(&a), &samples::images())
            .unwrap();
        let tb: Time = "2026-09-26T03:00:00Z".parse().unwrap();
        let b = store.reserve_id(tb, IncidentKind::Spike);
        store
            .save(
                ferrosky_guide_engine::incidents::model::Incident {
                    start: tb,
                    kind: IncidentKind::Spike,
                    ..samples::incident(&b)
                },
                &[],
            )
            .unwrap();
        (a, b)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn incidents_are_readable_and_manageable_without_a_connection() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = save_samples(dir.path());
        let g = guider(dir.path());
        let r = g.incident_recorder().unwrap();
        let mut rx = g.notifications();

        let list = r.incidents().await;
        assert_eq!(
            list.incidents
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            [b.as_str(), a.as_str()]
        );
        assert!(list.enabled);
        assert_eq!(list.recording_id, None);
        assert!(list.used_bytes > 0);
        assert_eq!(list.budget_bytes, 1000 * IncidentStoreOptions::MB);
        assert_eq!(list.max_incidents, 50);
        assert_eq!(list.simulator_budget_bytes, 200 * IncidentStoreOptions::MB);

        let incident = r.incident(&a).await.unwrap();
        assert_eq!(incident.frames.len(), 2);
        assert!(incident.frames[0].has_context);
        let context = r.incident_image(&a, "context", 11).await.unwrap();
        assert_eq!(
            (
                context.kind.as_str(),
                context.width,
                context.height,
                context.binning,
                context.bit_depth,
                context.x0
            ),
            ("context", 4, 2, 4, 16, 0)
        );
        assert_eq!(context.pixels.len(), 8);
        assert!(r.incident_image(&a, "key", 11).await.is_some());
        assert!(r.incident_image(&a, "key", 12).await.is_none());
        assert!(r.incident_image(&a, "whatever", 11).await.is_none());
        assert_eq!(
            r.incident_crops(&a, 11)
                .await
                .iter()
                .map(|c| c.star)
                .collect::<Vec<_>>(),
            [0, 1]
        );

        assert!(r.set_incident_kept(&a, true).await);
        assert!(
            r.incidents()
                .await
                .incidents
                .iter()
                .find(|i| i.id == a)
                .unwrap()
                .kept
        );
        assert_eq!(r.delete_all_incidents().await, 1);
        let deleted = loop {
            match rx.try_recv() {
                Ok(GuiderNotification::Incident(ev)) => break *ev,
                Ok(_) => {}
                Err(err) => panic!("no incident event: {err}"),
            }
        };
        assert_eq!(
            deleted,
            GuideIncidentEvent {
                action: GuideIncidentAction::Deleted,
                id: b.clone(),
                summary: None,
            }
        );
        assert!(r.delete_incident(&a).await);
        assert_eq!(r.incidents().await.incidents.len(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unknown_ids_never_fail() {
        let dir = tempfile::tempdir().unwrap();
        let g = guider(dir.path());
        let r = g.incident_recorder().unwrap();
        for id in ["20260101-000000-StarLost", "../../etc", ""] {
            assert!(r.incident(id).await.is_none());
            assert!(r.incident_image(id, "context", 1).await.is_none());
            assert_eq!(r.incident_crops(id, 1).await.len(), 0);
            assert!(!r.set_incident_kept(id, true).await);
            assert!(!r.delete_incident(id).await);
        }
        assert_eq!(r.delete_all_incidents().await, 0);
        let e = r.mark_incident(Some("note")).await.unwrap_err();
        assert!(e.contains("not connected"), "{e}");
    }

    /// A write-only sink like an HTTP response body.
    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn archive_is_a_zip_and_unknown_ids_write_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (id, _) = save_samples(dir.path());
        let g = guider(dir.path());
        let r = g.incident_recorder().unwrap();

        let nothing = Sink::default();
        assert!(
            !r.write_incident_archive("20260101-000000-StarLost", Box::new(nothing.clone()))
                .await
        );
        assert!(nothing.0.lock().is_empty());

        let out = Sink::default();
        assert!(r.write_incident_archive(&id, Box::new(out.clone())).await);
        let bytes = out.0.lock().clone();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let names: Vec<String> = zip
            .file_names()
            .filter_map(Result::ok)
            .map(std::borrow::Cow::into_owned)
            .collect();
        for n in [
            "incident.json",
            "context.fits",
            "crops.fits",
            "key.fits",
            "settings.json",
            "guide-log.txt",
            "app-log.txt",
            "README.txt",
        ] {
            assert!(names.iter().any(|x| x == n), "{n} in {names:?}");
        }
        let mut settings = String::new();
        zip.by_name("settings.json")
            .unwrap()
            .read_to_string(&mut settings)
            .unwrap();
        let json: serde_json::Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(json["pluginSettingsNow"]["IncidentRecorder"], "true");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn coach_and_status_while_disconnected() {
        let dir = tempfile::tempdir().unwrap();
        let g = guider(dir.path());
        let c = g.coach().unwrap();
        let st = c.coach_status();
        assert_eq!(st.phase, "Idle");
        assert!((st.current_exposure_seconds - g.options().exposure_s).abs() < 1e-12);
        let r = c.start_coach(None);
        assert!(!r.accepted);
        assert_eq!(r.message_code.as_deref(), Some("coach.notConnected"));
        assert!(!c.skip_coach_step() && !c.cancel_coach() && !c.dismiss_hint("x"));
        assert!(c.apply_coach_actions(&["x".to_owned()]).await.is_err());
        assert_eq!(c.coach_history(10).await.len(), 0);
        let status = g.advanced_status();
        assert!(status.hints.is_empty() && !status.coach_running);
        assert!(status.ra_algorithm_state.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_incident_budget_reaches_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let g = guider(dir.path());
        g.try_set_setting("IncidentBudgetMb", "2500").unwrap();
        assert_eq!(
            g.incident_store().options().budget_bytes,
            2500 * IncidentStoreOptions::MB
        );
        g.try_set_setting("IncidentRecorder", "false").unwrap();
        assert!(!g.incident_recorder().unwrap().incidents().await.enabled);
    }
}
