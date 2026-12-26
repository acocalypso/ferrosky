// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.cs

//! The guider: owns the capture loop and orchestrates star tracking, calibration, guide
//! algorithms, settling, dithering, statistics and the safety protocols (port of `Guider.cs` and
//! its partials).
//!
//! Host-agnostic: hardware comes in through [`CameraSource`], [`PulseOutput`] and [`MountState`],
//! time through [`Clock`]. All state lives in one [`GuiderInner`] behind a mutex that only the
//! loop task (and, while no loop runs, the caller of a command) holds, and never across an
//! `await`. Public commands are queued and executed on the loop between frames; their results are
//! delivered through the returned futures and the event callbacks.
//!
//! Events: the C# `EventRaised` handlers run synchronously, on the loop task. Here an event is
//! queued while the state is locked and delivered as soon as the lock is released (still on the
//! loop task, before it awaits anything), so a handler may call every accessor of the guider
//! (`settings`, `pixel_scale`, `lock_position`, `with_algorithms`, …) and post commands. Events of
//! a guide frame are held back until its pulses went out, as in C#. The futures returned by
//! `start_guiding`, `dither` and `select_star` complete at once, as the C#
//! `TaskCompletionSource`s do.
//!
//! Partials: `faults` (`Guider.Faults.cs`), `backlash` (`Guider.Backlash.cs`) and `rotator`
//! (`Guider.Rotator.cs`) are full ports. M7 adds drift tracking, pulse learning and
//! Predictive integration. Coach and incident session hooks are separate partials.

pub mod backlash;
pub mod coach;
pub mod dec_direction;
pub mod faults;
pub mod incidents;
pub mod play_model;
mod predictive;
pub mod pulse_model;
pub mod rotator;

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

use self::backlash::BacklashMemory;
use self::coach::CoachSeam;
use self::dec_direction::DecDirectionSeam;
use self::incidents::IncidentSeam;
use self::play_model::PlayModelSeam;
use self::predictive::PredictiveSession;
use self::pulse_model::PulseModelSeam;
use self::rotator::RotatorState;
use super::cycle_timing::{CycleTimer, GuideTiming};
use super::dither_planner::{DitherPlanner, FastRecenter};
use super::engine_faults::EngineFaults;
use super::events::{
    CalibratingEvent, GuidePulseTiming, GuideStepEvent, GuiderEvent, StarInfo, StarLostEvent,
};
use super::guide_errors::{GuideErrorCatalog, GuideErrorCode, GuideErrorInfo, GuideErrorSeverity};
use super::safety::{
    CameraFailureAction, CameraRetryPolicy, MountPauseReason, MountResponseMonitor,
    MountStateWatcher, ReacquireAction, ReacquirePolicy, RunawayCause, RunawayDetector,
    SafetyVerdict, SlowProcessingMonitor, SlowProcessingVerdict,
};
use super::settings::{AlgorithmSettings, GuiderSettings};
use super::settle_monitor::{SettleMonitor, SettleOutcome, SettleParams};
use super::state::GuiderState;
use crate::algorithms::axis_corrector::{AxisCorrector, GuideCorrection};
use crate::algorithms::factory::{self, UnsupportedAlgorithm};
use crate::algorithms::i_guide_algorithm::GuideAlgorithm;
use crate::algorithms::min_move;
use crate::algorithms::move_options::MoveOptions;
use crate::algorithms::predictive::{PredictiveAlgorithm, as_predictive, as_predictive_mut};
use crate::calibration::adjuster::{
    self, CalibrationAdjustment, CalibrationAlertType, ScopePointing,
};
use crate::calibration::calibration_data::CalibrationData;
use crate::calibration::calibration_process::{
    CalibrationContext, CalibrationErrorCode, CalibrationProcess, CalibrationUpdate,
};
use crate::calibration::dec_flip_verifier::{DecFlipVerdict, DecFlipVerifier};
use crate::calibration::mount_transform::MountTransform;
use crate::calibration::sanity_checker::CalibrationIssueType;
use crate::calibration::step_calculator;
use crate::core::clock::{Clock, Time};
use crate::core::directions::{DecGuideMode, GuideAxis, GuideDirection};
use crate::core::guide_frame::GuideFrame;
use crate::core::guide_point::GuidePoint;
use crate::core::hardware::{
    CameraSource, CaptureRequest, GuideCameraError, MountSnapshot, MountState, PulseError,
    PulseOutput,
};
use crate::core::int_rect::IntRect;
use crate::core::optics::GuideOptics;
use crate::core::pulse_command::PulseCommand;
use crate::imaging::frame_preprocessor::FramePreprocessor;
use crate::multi_star::measurement_uncertainty::MeasurementUncertainty;
use crate::multi_star::multi_star_tracker::MultiStarTracker;
use crate::multi_star::types::{
    MultiStarFrameResult, StarSelectionError, StarSelectionResult, StarSnapshot, TrackedStarStatus,
    TrackerOutcome, TrackerState,
};
use crate::stars::star::GuideStar;
use crate::stats::guiding_statistics::{GuideStepSample, GuidingStatistics, GuidingStatsSnapshot};

/// Outcome of a guide start or dither: completes when settling finished (PHD2 `SettleDone`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettleResult {
    /// True when settled.
    pub success: bool,
    /// Error text on failure.
    pub error: Option<String>,
    /// Frames during settling.
    pub total_frames: i32,
    /// Frames dropped during settling.
    pub dropped_frames: i32,
    /// Error code (C# default `None`).
    pub code: GuideErrorCode,
}

impl SettleResult {
    /// Error text of [`SettleResult::cancelled`].
    pub const CANCELLED: &'static str = "cancelled";

    /// A failure with `detail`, or the catalogue title of `code` when `detail` is `None`.
    #[must_use]
    pub fn failed(code: GuideErrorCode, detail: Option<String>) -> Self {
        Self {
            success: false,
            error: Some(detail.unwrap_or_else(|| GuideErrorCatalog::get(code).title)),
            total_frames: 0,
            dropped_frames: 0,
            code,
        }
    }

    /// The caller's cancellation token was cancelled (C# completes the task as cancelled, which
    /// throws `OperationCanceledException`): a failure with the error text [`Self::CANCELLED`].
    #[must_use]
    pub fn cancelled() -> Self {
        Self::failed(GuideErrorCode::None, Some(Self::CANCELLED.to_owned()))
    }

    /// True for [`SettleResult::cancelled`].
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        !self.success
            && self.code == GuideErrorCode::None
            && self.error.as_deref() == Some(Self::CANCELLED)
    }

    fn settled(total_frames: i32, dropped_frames: i32) -> Self {
        Self {
            success: true,
            error: None,
            total_frames,
            dropped_frames,
            code: GuideErrorCode::None,
        }
    }
}

/// Event callback (C# `EventRaised`); runs on the loop task and must not block.
pub type EventHandler = Arc<dyn Fn(&GuiderEvent) + Send + Sync>;

/// A command queued for the loop (C# `Action` posted to the command queue).
type Command = Box<dyn FnOnce(&mut GuiderInner) + Send>;

const MOUNT_NAME: &str = "Mount";

// guiding frames in a row with every secondary star lost before they are found again (about a
// minute at 2 s)
const SECONDARY_REFRESH_FRAMES: i32 = 30;

// a Dec runaway this soon after a meridian flip inverts Dec once instead of stopping
// (ARCHITECTURE.md, "Calibration")
const FLIP_RUNAWAY_WINDOW: Duration = Duration::from_mins(15);

// frames whose offset was not a finite number since the last one that was; the guider stops at
// MAX_NON_FINITE_FRAMES
const MAX_NON_FINITE_FRAMES: i32 = 10;

/// What `safe_snapshot` returns when the mount state could not be read.
fn unknown_mount() -> MountSnapshot {
    MountSnapshot {
        is_connected: false,
        ..MountSnapshot::default()
    }
}

/// `TimeSpan` ticks (100 ns) of `later - earlier`.
fn ticks_between(later: Time, earlier: Time) -> i64 {
    i64::try_from((later.as_nanosecond() - earlier.as_nanosecond()) / 100).unwrap_or(i64::MAX)
}

/// `(later - earlier).TotalSeconds`.
#[allow(clippy::cast_precision_loss, reason = "C# TimeSpan.TotalSeconds")]
fn seconds_between(later: Time, earlier: Time) -> f64 {
    ticks_between(later, earlier) as f64 / 10_000_000.0
}

fn duration_ticks(d: Duration) -> i64 {
    i64::try_from(d.as_nanos() / 100).unwrap_or(i64::MAX)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------------ pending operations

/// State of a pending start or dither (the C# `TaskCompletionSource` plus `Follow`).
#[derive(Debug, Clone)]
enum OpSlot {
    Waiting,
    Done(SettleResult),
    /// Replaced by a newer start or dither: completes with its outcome.
    Following(Arc<OpCell>),
}

#[derive(Debug)]
struct OpCell {
    slot: Mutex<OpSlot>,
    notify: Notify,
    ct: CancellationToken,
}

impl OpCell {
    fn new(ct: CancellationToken) -> Arc<Self> {
        Arc::new(Self {
            slot: Mutex::new(OpSlot::Waiting),
            notify: Notify::new(),
            ct,
        })
    }

    /// C# `TrySetResult`: only the first completion counts, and a cancellation of the caller's
    /// token completed the task already (C# `ct.Register(() => tcs.TrySetCanceled())`).
    fn complete(&self, r: SettleResult) {
        {
            let mut slot = lock(&self.slot);
            if !matches!(*slot, OpSlot::Waiting) {
                return;
            }
            *slot = OpSlot::Done(if self.ct.is_cancelled() {
                SettleResult::cancelled()
            } else {
                r
            });
        }
        self.notify.notify_waiters();
    }

    /// C# `Follow`: completes with the outcome of the operation that replaced this one.
    fn follow(&self, newer: Arc<Self>) {
        {
            let mut slot = lock(&self.slot);
            if !matches!(*slot, OpSlot::Waiting) {
                return;
            }
            *slot = if self.ct.is_cancelled() {
                OpSlot::Done(SettleResult::cancelled())
            } else {
                OpSlot::Following(newer)
            };
        }
        self.notify.notify_waiters();
    }

    /// The caller's side: the outcome, the replaced operation's outcome, or a cancellation.
    async fn wait(self: Arc<Self>) -> SettleResult {
        let own = self.ct.clone();
        let mut cur = self;
        let mut followed: Vec<CancellationToken> = Vec::new();
        loop {
            let slot = lock(&cur.slot).clone();
            if let OpSlot::Following(newer) = slot {
                followed.push(newer.ct.clone());
                cur = newer;
                continue;
            }

            let cell = cur.clone();
            let notified = cell.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let slot = lock(&cell.slot).clone();
            match slot {
                OpSlot::Done(r) => return r,
                OpSlot::Following(_) => continue,
                OpSlot::Waiting => {}
            }

            if own.is_cancelled() {
                return SettleResult::cancelled();
            }
            if followed.iter().any(CancellationToken::is_cancelled) {
                return replaced_cancelled();
            }
            let replaced = async {
                if followed.is_empty() {
                    std::future::pending::<()>().await;
                } else {
                    futures::future::select_all(followed.iter().map(|c| Box::pin(c.cancelled())))
                        .await;
                }
            };
            tokio::select! {
                () = own.cancelled() => return SettleResult::cancelled(),
                () = replaced => return replaced_cancelled(),
                () = &mut notified => {}
            }
        }
    }
}

fn replaced_cancelled() -> SettleResult {
    SettleResult::failed(
        GuideErrorCode::None,
        Some("the operation that replaced this one was cancelled".to_owned()),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingKind {
    Guide,
    Dither,
}

#[derive(Debug, Clone)]
struct PendingOperation {
    kind: PendingKind,
    settle: SettleParams,
    cell: Arc<OpCell>,
}

impl PendingOperation {
    fn new(kind: PendingKind, settle: SettleParams, ct: CancellationToken) -> Self {
        Self {
            kind,
            settle,
            cell: OpCell::new(ct),
        }
    }
}

/// What the loop hands to the event handlers, in order. Completions of the callers' futures are
/// not queued: as the C# `TaskCompletionSource`s they complete at once (a handler of a later
/// event sees them completed).
enum Outgoing {
    Event(GuiderEvent),
}

// ------------------------------------------------------------------------------- inner state

/// All guider state (the fields of the C# class and its partials), owned by the loop task.
/// Per-partial state sits in sub-structs so the M7 seams change locally.
#[allow(
    clippy::struct_excessive_bools,
    reason = "1:1 port of the C# Guider fields"
)]
pub(crate) struct GuiderInner {
    camera: Arc<dyn CameraSource>,
    mount: Arc<dyn MountState>,
    clock: Arc<dyn Clock>,
    faults: Arc<EngineFaults>,
    cycle_timer: Arc<CycleTimer>,
    settle: SettleMonitor,
    recenter: FastRecenter,
    dec_flip: DecFlipVerifier,
    dither_planner: DitherPlanner,
    preprocessor: FramePreprocessor,

    settings: GuiderSettings,
    // settings as set by the host; `settings` = base_settings plus the coach's overlay (M7)
    base_settings: GuiderSettings,
    tracker: MultiStarTracker,
    corrector: AxisCorrector,
    stats: GuidingStatistics,
    runaway: RunawayDetector,
    response: MountResponseMonitor,
    mount_watch: MountStateWatcher,
    camera_retry: CameraRetryPolicy,
    reacquire: ReacquirePolicy,
    slow_processing: SlowProcessingMonitor,

    state: GuiderState,
    calibration: Option<CalibrationData>,
    adjustment: Option<CalibrationAdjustment>,
    transform: Option<MountTransform>,
    calibration_process: Option<CalibrationProcess>,
    calibration_lost: LostStar,
    lock_position: GuidePoint,
    frame_number: i64,
    guide_start: Time,
    pixel_scale: f64,
    frame_width: i32,
    frame_height: i32,

    auto_select_requested: bool,
    auto_select_attempts_left: i32,
    // manual star selection waiting for the next looping frame
    manual_select: Option<(GuidePoint, oneshot::Sender<StarSelectionResult>)>,

    // guiding frames in a row with the primary found and every measured secondary star lost
    secondaries_lost_frames: i32,
    pending: Option<PendingOperation>,
    start_guiding_requested: bool,
    force_calibration: bool,
    full_pause: bool,
    auto_paused: bool,
    needs_restart_after_move: bool,
    user_paused: bool,
    lost_timeout_alerted: bool,
    flip_time: Option<Time>,
    flip_inverted: bool,
    defer_events: bool,
    deferred_events: Vec<Outgoing>,
    // events and completions to hand out once the state is unlocked
    out: Vec<Outgoing>,
    // A dither switched a one-direction Dec mode (North/South) to both directions for its settle
    // (PHD2 PhdController). The mode in force is always settings.dec_guide_mode.
    dec_both_ways_for_settle: bool,
    pulse_failures: i32,

    // correction the pulses of this frame's guide step apply, reported to the algorithms once
    // they went out
    pending_correction: Option<(f64, f64)>,
    last_good_mass: f64,
    last_good_snr: f64,

    // a driver that rejects pulses may do so at every Dec reversal: alert once per interval
    last_pulse_rejected_alert: Option<Time>,
    pulses_rejected_since_alert: i32,
    last_error: Option<GuideErrorInfo>,
    last_stats: Option<GuidingStatsSnapshot>,
    last_star_position: GuidePoint,
    non_finite_frames: i32,

    rotator: RotatorState,
    backlash: BacklashMemory,
    coach: CoachSeam,
    dec_direction: DecDirectionSeam,
    pulse_model: PulseModelSeam,
    predictive: PredictiveSession,
    play_model: PlayModelSeam,
    incidents: IncidentSeam,
}

/// The pulses of a guide frame, sent by the loop without the state locked.
struct PulseJob {
    pulses: Vec<PulseCommand>,
    simultaneous: bool,
}

struct PulseAttempt {
    issued_after_frame_ms: f64,
    sample: GuidePulseTiming,
    error: Option<PulseError>,
}

#[derive(Default)]
struct PulseMeasurements {
    first_issue_ms: Option<f64>,
    samples: Vec<GuidePulseTiming>,
}

impl PulseMeasurements {
    fn record(&mut self, attempt: PulseAttempt) -> Option<PulseError> {
        self.first_issue_ms = Some(
            self.first_issue_ms
                .map_or(attempt.issued_after_frame_ms, |first| {
                    first.min(attempt.issued_after_frame_ms)
                }),
        );
        self.samples.push(attempt.sample);
        attempt.error
    }
}

/// What the loop does next (the parts of `LoopAsync` before the capture).
enum LoopStep {
    Stop,
    PauseDelay,
    Capture(CaptureRequest, MountSnapshot),
}

/// Loop task bookkeeping (C# `loopTask`, `loopCts`, `forcedRestart`).
#[derive(Default)]
struct LoopCtl {
    running: bool,
    cts: Option<CancellationToken>,
    done: Option<Shared<BoxFuture<'static, ()>>>,
    forced_restart: bool,
    forced_restart_token: Option<CancellationToken>,
}

/// State shared between the handles and the loop task.
struct SharedState {
    inner: Mutex<GuiderInner>,
    commands: Mutex<VecDeque<Command>>,
    handlers: Mutex<Vec<EventHandler>>,
    outbox: Mutex<VecDeque<Outgoing>>,
    delivering: AtomicBool,
    loop_ctl: Mutex<LoopCtl>,
    auto_start_loop: AtomicBool,
    camera: Arc<dyn CameraSource>,
    output: Arc<dyn PulseOutput>,
    clock: Arc<dyn Clock>,
    faults: Arc<EngineFaults>,
    cycle_timer: Arc<CycleTimer>,
}

/// How long the star has been missing while something is being measured with it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct LostStar {
    frames: i32,
    since: Option<Time>,
}

impl LostStar {
    /// Fewest frames without a star before the clock decides.
    const MIN_FRAMES: i32 = 5;

    /// Counts a frame without the star; `true` once the lost star timeout has passed.
    ///
    /// The original counts exposure times only. A camera that needs much longer for a frame than
    /// it exposes would then wait for many minutes, so the time that really passed counts too.
    pub(super) fn too_long(&mut self, settings: &GuiderSettings, now: Time) -> bool {
        self.frames += 1;
        let since = *self.since.get_or_insert(now);
        let timeout = settings.safety.reacquire_timeout_sec;
        let exposed = f64::from(self.frames) * settings.exposure_ms.max(1.0) / 1000.0;
        let passed = now.duration_since(since).as_secs_f64();
        exposed > timeout || (self.frames >= Self::MIN_FRAMES && passed > timeout)
    }
}

/// The guider (see the module documentation). Cloning gives another handle to the same guider.
#[derive(Clone)]
pub struct Guider {
    shared: Arc<SharedState>,
}

impl std::fmt::Debug for Guider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Guider")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

// ---------------------------------------------------------------------------- public commands

impl Guider {
    /// Creates a guider. `dither_seed` seeds the dither planner's `DotnetRandom` (C# `int?`).
    #[must_use]
    pub fn new(
        camera: Arc<dyn CameraSource>,
        output: Arc<dyn PulseOutput>,
        mount: Arc<dyn MountState>,
        clock: Arc<dyn Clock>,
        settings: GuiderSettings,
        preprocessor: Option<FramePreprocessor>,
        dither_seed: Option<i32>,
    ) -> Self {
        let faults = Arc::new(EngineFaults::new());
        let cycle_timer = Arc::new(CycleTimer::new());
        let safety = settings.safety.clone();
        let mut inner = GuiderInner {
            camera: camera.clone(),
            mount,
            clock: clock.clone(),
            faults: faults.clone(),
            cycle_timer: cycle_timer.clone(),
            settle: SettleMonitor::new(),
            recenter: FastRecenter::new(),
            dec_flip: DecFlipVerifier::new(None),
            dither_planner: DitherPlanner::new(dither_seed),
            preprocessor: preprocessor.unwrap_or_default(),
            settings: settings.clone(),
            base_settings: GuiderSettings::default(),
            tracker: MultiStarTracker::new(None, None),
            corrector: AxisCorrector::create_default(0.2),
            stats: GuidingStatistics::default(),
            runaway: RunawayDetector::new(&safety),
            response: MountResponseMonitor::new(&safety),
            mount_watch: MountStateWatcher::new(&safety),
            camera_retry: CameraRetryPolicy::new(&safety),
            reacquire: ReacquirePolicy::new(&safety),
            slow_processing: SlowProcessingMonitor::new(&safety),
            state: GuiderState::Stopped,
            calibration: None,
            adjustment: None,
            transform: None,
            calibration_process: None,
            calibration_lost: LostStar::default(),
            lock_position: GuidePoint::INVALID,
            frame_number: 0,
            guide_start: clock.utc_now(),
            pixel_scale: 1.0,
            frame_width: 0,
            frame_height: 0,
            auto_select_requested: false,
            auto_select_attempts_left: 0,
            manual_select: None,
            secondaries_lost_frames: 0,
            pending: None,
            start_guiding_requested: false,
            force_calibration: false,
            full_pause: false,
            auto_paused: false,
            needs_restart_after_move: false,
            user_paused: false,
            lost_timeout_alerted: false,
            flip_time: None,
            flip_inverted: false,
            defer_events: false,
            deferred_events: Vec::new(),
            out: Vec::new(),
            dec_both_ways_for_settle: false,
            pulse_failures: 0,
            pending_correction: None,
            last_good_mass: 0.0,
            last_good_snr: 0.0,
            last_pulse_rejected_alert: None,
            pulses_rejected_since_alert: 0,
            last_error: None,
            last_stats: None,
            last_star_position: GuidePoint::INVALID,
            non_finite_frames: 0,
            rotator: RotatorState::default(),
            backlash: BacklashMemory::default(),
            coach: CoachSeam::default(),
            dec_direction: DecDirectionSeam::default(),
            pulse_model: PulseModelSeam::default(),
            predictive: PredictiveSession::default(),
            play_model: PlayModelSeam::default(),
            incidents: IncidentSeam::default(),
        };
        inner.apply_settings(&settings, true);
        inner.base_settings = settings;
        let shared = Arc::new(SharedState {
            inner: Mutex::new(inner),
            commands: Mutex::new(VecDeque::new()),
            handlers: Mutex::new(Vec::new()),
            outbox: Mutex::new(VecDeque::new()),
            delivering: AtomicBool::new(false),
            loop_ctl: Mutex::new(LoopCtl::default()),
            auto_start_loop: AtomicBool::new(true),
            camera,
            output,
            clock,
            faults,
            cycle_timer,
        });
        let g = Self { shared };
        // the initial settings may have reported a fault (an algorithm M5 does not have)
        g.shared.with_inner(GuiderInner::drain_published_events);
        g
    }

    /// Adds an event handler (C# `EventRaised +=`).
    pub fn on_event(&self, f: EventHandler) {
        lock(&self.shared.handlers).push(f);
    }

    /// Whether commands start the capture loop when it is not running (C# `AutoStartLoop`,
    /// default true). Tests driving the guider in virtual time set this to false, queue commands,
    /// then call [`start_looping`](Self::start_looping).
    pub fn set_auto_start_loop(&self, on: bool) {
        self.shared.auto_start_loop.store(on, Ordering::SeqCst);
    }

    /// Whether commands start the capture loop (C# `AutoStartLoop`).
    #[must_use]
    pub fn auto_start_loop(&self) -> bool {
        self.shared.auto_start_loop.load(Ordering::SeqCst)
    }

    /// True while the capture loop task runs (C# `IsLoopRunning`).
    #[must_use]
    pub fn is_loop_running(&self) -> bool {
        self.shared.is_loop_running()
    }

    /// Starts looping exposures (PHD2 `loop`). The loop ends when `ct` is cancelled or on
    /// [`stop_capture`](Self::stop_capture). Needs a tokio runtime.
    pub fn start_looping(&self, ct: CancellationToken) {
        if !self.is_loop_running() {
            self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Guiding));
        }

        self.post(|g| {
            if matches!(g.state, GuiderState::Stopped | GuiderState::Failed) {
                g.clear_requests();
                g.set_state(GuiderState::Looping);
            }
        });
        self.shared.ensure_loop(Some(ct), true);
    }

    /// Stops the capture loop and waits for it (PHD2 `stop_capture`). Guiding stops too.
    pub async fn stop_capture(&self) {
        self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Stopped));
        let done = {
            let ctl = lock(&self.shared.loop_ctl);
            if let Some(cts) = &ctl.cts {
                cts.cancel();
            }
            ctl.done.clone()
        };
        if let Some(d) = done {
            d.await;
        }

        // best effort
        self.shared.camera.abort().await;
    }

    /// Waits until the loop task ended (for hosts and tests).
    pub async fn wait_for_loop(&self) {
        let done = lock(&self.shared.loop_ctl).done.clone();
        if let Some(d) = done {
            d.await;
        }
    }

    /// Selects the best star on the next frame (PHD2 `find_star`).
    pub fn auto_select_star(&self) {
        self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Guiding));
        self.post(|g| {
            if g.state.is_guiding_active()
                || g.state == GuiderState::Calibrating
                || g.coach.has_hook()
            {
                // the guide star cannot be changed while guiding
                return;
            }

            g.request_auto_select();
            if matches!(g.state, GuiderState::Stopped | GuiderState::Failed) {
                g.set_state(GuiderState::Looping);
            }
        });
        self.shared.ensure_loop(None, false);
    }

    /// Selects the star nearest `p` (frame px, within the search region) as the guide star on the
    /// next frame, like clicking a star in PHD2; in multi-star mode its secondary stars are found
    /// around it. Only while looping exposures without guiding: completes with
    /// [`StarSelectionError::Busy`] while guiding, calibrating or starting to guide, with
    /// [`StarSelectionError::NotLooping`] when not looping, and with
    /// [`StarSelectionError::Cancelled`] when `ct` is cancelled.
    pub fn select_star(
        &self,
        p: GuidePoint,
        ct: CancellationToken,
    ) -> impl Future<Output = StarSelectionResult> + Send + 'static + use<> {
        let (tx, rx) = oneshot::channel();
        self.post(move |g| {
            if g.state.is_guiding_active()
                || g.state == GuiderState::Calibrating
                || g.coach.has_hook()
                || g.start_guiding_requested
            {
                let _ = tx.send(StarSelectionResult::failed(
                    StarSelectionError::Busy,
                    StarSnapshot::zero(),
                ));
                return;
            }

            if !matches!(g.state, GuiderState::Looping | GuiderState::Selected) {
                let _ = tx.send(StarSelectionResult::failed(
                    StarSelectionError::NotLooping,
                    StarSnapshot::zero(),
                ));
                return;
            }

            g.cancel_manual_select();
            g.manual_select = Some((p, tx));
        });

        // no loop to run the command: answer now
        if !self.is_loop_running() {
            self.shared.drain_commands_now();
        }

        async move {
            let cancelled =
                || StarSelectionResult::failed(StarSelectionError::Cancelled, StarSnapshot::zero());
            tokio::select! {
                () = ct.cancelled() => cancelled(),
                r = rx => r.unwrap_or_else(|_| cancelled()),
            }
        }
    }

    /// Starts guiding (PHD2 `guide`): selects a star if needed, calibrates if needed (or forced),
    /// starts guiding and completes once settled. The command is queued before this returns. A
    /// cancelled `ct` completes the future with [`SettleResult::cancelled`].
    pub fn start_guiding(
        &self,
        s: SettleParams,
        force_calibration: bool,
        ct: CancellationToken,
    ) -> impl Future<Output = SettleResult> + Send + 'static + use<> {
        self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Guiding));
        self.start_guiding_core(s, force_calibration, ct, None, false)
    }

    fn start_guiding_core(
        &self,
        s: SettleParams,
        force_calibration: bool,
        ct: CancellationToken,
        loop_token: Option<CancellationToken>,
        force_loop: bool,
    ) -> impl Future<Output = SettleResult> + Send + 'static + use<> {
        let op = PendingOperation::new(PendingKind::Guide, s, ct);
        let cell = op.cell.clone();
        self.post(move |g| g.start_guiding_command(op, force_calibration));
        self.shared.ensure_loop(loop_token, force_loop);
        cell.wait()
    }

    /// Stops guiding but keeps looping with the star selected.
    pub fn stop_guiding(&self) {
        self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Guiding));
        self.post(|g| g.stop_guiding_core(GuiderState::Selected));
    }

    /// Dithers by up to `amount_px` pixels (PHD2 `dither`); completes when settled.
    pub fn dither(
        &self,
        amount_px: f64,
        ra_only: bool,
        s: SettleParams,
        ct: CancellationToken,
    ) -> impl Future<Output = SettleResult> + Send + 'static + use<> {
        self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Dither));
        let op = PendingOperation::new(PendingKind::Dither, s, ct);
        let cell = op.cell.clone();
        self.post(move |g| g.dither_core(amount_px, ra_only, op));
        if !self.is_loop_running() && self.auto_start_loop() {
            cell.complete(SettleResult::failed(
                GuideErrorCode::DitherFailed,
                Some("not guiding".to_owned()),
            ));
        }

        cell.wait()
    }

    /// Pauses guiding (PHD2 `set_paused`); `full` also stops the exposures.
    pub fn pause(&self, full: bool) {
        self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Guiding));
        self.post(move |g| g.pause_core(full));
    }

    /// Resumes after [`pause`](Self::pause) or after an auto-pause that requires an explicit
    /// resume.
    pub fn resume(&self) {
        self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Guiding));
        self.post(GuiderInner::resume_command);
    }

    /// Forgets the calibration (PHD2 `clear_calibration`).
    pub fn clear_calibration(&self) {
        self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Guiding));
        self.post(|g| {
            if g.state.is_guiding_active() || g.state == GuiderState::Calibrating {
                g.stop_guiding_core(GuiderState::Selected);
            }

            g.calibration = None;
            g.adjustment = None;
            g.transform = None;
            g.tracker.camera_to_mount = None;
        });
    }

    /// Uses a stored calibration; it is adjusted for the current pointing when guiding starts.
    pub fn load_calibration(&self, c: CalibrationData) {
        self.post(move |g| {
            if g.state.is_guiding_active() || g.state == GuiderState::Calibrating {
                // applied on the next start; never swap the calibration under a running guide
                // loop
                return;
            }

            g.calibration = Some(c);
            g.adjustment = None;
            g.transform = None;
        });

        // no loop to apply it: apply now so hosts see the stored calibration before guiding
        if !self.is_loop_running() {
            self.shared.drain_commands_now();
        }
    }

    /// Sets the lock position explicitly (PHD2 `set_lock_position`).
    pub fn set_lock_position(&self, p: GuidePoint) {
        self.with_inner_now(|g| g.interrupt_coach(coach::CoachInterruptReason::Guiding));
        self.post(move |g| {
            if g.frame_width > 0 && !g.tracker.is_valid_lock_position(p) {
                g.alert(GuideErrorCode::LockPositionNearEdge, None);
                return;
            }

            // the offsets jump with the lock position; the open-loop Dec position continues in a
            // new segment
            g.dec_direction.dec_drift.break_segment();
            g.pulse_model.interrupt(false);
            g.set_lock_position_core(p);
            let snapshot = g.safe_snapshot();
            g.note_star_rotator_angle(&snapshot);
        });
    }

    /// Applies new settings (takes effect between frames).
    pub fn update_settings(&self, s: GuiderSettings) {
        self.post(move |g| {
            g.base_settings = s;
            let composed = g.compose_settings();
            g.apply_settings(&composed, false);
        });
        if !self.is_loop_running() {
            self.shared.drain_commands_now();
        }
    }

    // ------------------------------------------------------------------------------ accessors

    /// The application state.
    #[must_use]
    pub fn state(&self) -> GuiderState {
        self.read(|g| g.state)
    }

    /// True while settling.
    #[must_use]
    pub fn is_settling(&self) -> bool {
        self.read(|g| g.settle.is_active())
    }

    /// The current settings.
    #[must_use]
    pub fn settings(&self) -> GuiderSettings {
        self.read(|g| g.settings.clone())
    }

    /// The current (pier/binning adjusted) calibration, `None` when not calibrated.
    #[must_use]
    pub fn calibration(&self) -> Option<CalibrationData> {
        self.read(|g| g.calibration.clone())
    }

    /// The lock position.
    #[must_use]
    pub fn lock_position(&self) -> GuidePoint {
        self.read(|g| g.lock_position)
    }

    /// Image scale of the guide frames, ″/px.
    #[must_use]
    pub fn pixel_scale(&self) -> f64 {
        self.read(|g| g.pixel_scale)
    }

    /// The last warning or critical error.
    #[must_use]
    pub fn last_error(&self) -> Option<GuideErrorInfo> {
        self.read(|g| g.last_error.clone())
    }

    /// The latest statistics snapshot (updated every guide frame).
    #[must_use]
    pub fn statistics(&self) -> Option<GuidingStatsSnapshot> {
        self.read(|g| g.last_stats.clone())
    }

    /// The guide loop's timing; `None` before the first cycle.
    #[must_use]
    pub fn timing(&self) -> Option<GuideTiming> {
        self.shared.cycle_timer.timing()
    }

    /// Search region actually used by star tracking, px.
    #[must_use]
    pub fn search_region(&self) -> i32 {
        self.read(|g| g.tracker.search_region())
    }

    /// Runs `f` with the RA and Dec algorithms (read-only use: parameters for logs and UIs).
    /// `f` must not call other methods of this guider.
    pub fn with_algorithms<R>(
        &self,
        f: impl FnOnce(&dyn GuideAlgorithm, &dyn GuideAlgorithm) -> R,
    ) -> R {
        let g = lock(&self.shared.inner);
        f(
            g.corrector.ra_algorithm.as_ref(),
            g.corrector.dec_algorithm.as_ref(),
        )
    }

    /// Apply a replay fixture's algorithm changes between guide frames.
    #[doc(hidden)]
    pub fn with_algorithms_mut(
        &self,
        f: impl FnOnce(&mut dyn GuideAlgorithm, &mut dyn GuideAlgorithm) + Send + 'static,
    ) {
        self.post(move |inner| {
            f(
                inner.corrector.ra_algorithm.as_mut(),
                inner.corrector.dec_algorithm.as_mut(),
            );
        });
        if !self.is_loop_running() {
            self.shared.drain_commands_now();
        }
    }

    /// The Dec guide mode the corrector uses now (both directions while a dither of a
    /// one-direction mode settles). For tests and diagnostics (C# internal `DecGuideModeNow`).
    #[must_use]
    pub fn dec_guide_mode_now(&self) -> DecGuideMode {
        self.read(|g| g.corrector.dec_guide_mode())
    }

    // ------------------------------------------------------------------------------- helpers

    /// Queues a command; commands issued while the loop is not running are applied when it
    /// starts (C# `Post`).
    fn post(&self, f: impl FnOnce(&mut GuiderInner) + Send + 'static) {
        lock(&self.shared.commands).push_back(Box::new(f));
    }

    /// Reads the state.
    fn read<R>(&self, f: impl FnOnce(&GuiderInner) -> R) -> R {
        f(&lock(&self.shared.inner))
    }

    /// Runs `f` on the state now, on the caller (the C# code that runs before posting).
    fn with_inner_now<R>(&self, f: impl FnOnce(&mut GuiderInner) -> R) -> R {
        self.shared.with_inner(f)
    }
}

// ----------------------------------------------------------------------------------- the loop

impl SharedState {
    fn is_loop_running(&self) -> bool {
        lock(&self.loop_ctl).running
    }

    /// Locks the state, runs `f`, unlocks and hands out what `f` emitted.
    fn with_inner<R>(&self, f: impl FnOnce(&mut GuiderInner) -> R) -> R {
        let (r, out) = {
            let mut g = lock(&self.inner);
            let r = f(&mut g);
            (r, std::mem::take(&mut g.out))
        };
        self.publish(out);
        r
    }

    /// C# `DrainCommands` (without the lock held by the caller).
    fn drain_commands_now(&self) {
        self.with_inner(|g| self.drain_commands(g));
    }

    fn drain_commands(&self, g: &mut GuiderInner) {
        loop {
            let next = lock(&self.commands).pop_front();
            match next {
                Some(c) => c(g),
                None => break,
            }
        }

        g.drain_published_events();
    }

    fn has_commands(&self) -> bool {
        !lock(&self.commands).is_empty()
    }

    /// Queues `items` for the handlers and delivers them unless another call is delivering.
    fn publish(&self, items: Vec<Outgoing>) {
        if !items.is_empty() {
            lock(&self.outbox).extend(items);
        }

        loop {
            if self.delivering.swap(true, Ordering::SeqCst) {
                // the active delivery (an outer call on this task, or another thread) hands them
                // out
                return;
            }

            loop {
                let next = lock(&self.outbox).pop_front();
                match next {
                    Some(item) => self.deliver(item),
                    None => break,
                }
            }

            self.delivering.store(false, Ordering::SeqCst);
            if lock(&self.outbox).is_empty() {
                return;
            }
        }
    }

    fn deliver(&self, item: Outgoing) {
        match item {
            Outgoing::Event(e) => {
                let handlers: Vec<EventHandler> = lock(&self.handlers).clone();
                for h in handlers {
                    let r = std::panic::catch_unwind(AssertUnwindSafe(|| h(&e)));
                    if let Err(payload) = r {
                        // a faulty subscriber must never break the guide loop (rate-limited)
                        let message = panic_message(payload.as_ref());
                        if let Some(fault) = self.faults.report(
                            self.clock.utc_now(),
                            "Guider.EventSubscriber",
                            "panic",
                            &message,
                            None,
                        ) {
                            lock(&self.outbox).push_back(Outgoing::Event(fault));
                        }
                    }
                }
            }
        }
    }

    /// C# `EnsureLoop`.
    fn ensure_loop(self: &Arc<Self>, token: Option<CancellationToken>, force: bool) {
        if !force && !self.auto_start_loop.load(Ordering::SeqCst) {
            return;
        }

        // the coach is using the camera outside the loop: start once it releases the camera
        if self.defer_loop_for_camera_lease(token.as_ref()) {
            return;
        }

        let mut ctl = lock(&self.loop_ctl);
        if ctl.running {
            if force {
                // the loop may be finishing: make sure a forced start is not lost
                ctl.forced_restart = true;
                ctl.forced_restart_token = token;
            }

            return;
        }

        let cts = token.map_or_else(CancellationToken::new, |t| t.child_token());
        ctl.cts = Some(cts.clone());
        ctl.running = true;
        let me = self.clone();
        let handle = tokio::spawn(async move {
            me.loop_async(cts).await;
            me.loop_finished();
        });
        ctl.done = Some(handle.map(|_| ()).boxed().shared());
    }

    /// The loop task ended (C# `ContinueWith`): commands posted while it was finishing would
    /// otherwise wait for the next start.
    fn loop_finished(self: &Arc<Self>) {
        let (restart, token) = {
            let mut ctl = lock(&self.loop_ctl);
            ctl.running = false;
            let r = (ctl.forced_restart, ctl.forced_restart_token.take());
            ctl.forced_restart = false;
            r
        };

        if self.has_commands() && (self.auto_start_loop.load(Ordering::SeqCst) || restart) {
            self.ensure_loop(token, restart);
        }
    }

    /// C# `LoopAsync`.
    async fn loop_async(self: &Arc<Self>, ct: CancellationToken) {
        let r = AssertUnwindSafe(self.loop_body(&ct)).catch_unwind().await;
        if let Err(payload) = r {
            // the host logs this fault; emitted directly, not through the rate limit
            let message = format!("panic: {}", panic_message(payload.as_ref()));
            self.with_inner(|g| {
                g.defer_events = false;
                let now = g.clock.utc_now();
                g.emit(GuiderEvent::EngineFault {
                    t: now,
                    source: "Guider.Loop".to_owned(),
                    message: message.clone(),
                    suppressed: 0,
                    details: Some(message.clone()),
                    fatal: true,
                });
                g.fail(GuideErrorCode::Internal, Some(message));
            });
        }

        // finally
        let cancelled = ct.is_cancelled();
        self.with_inner(|g| {
            g.defer_events = false;
            g.cycle_timer.discard();
            self.drain_commands(g);
            let now = g.clock.utc_now();
            if g.state.is_guiding_active() || g.state == GuiderState::Calibrating {
                g.emit(GuiderEvent::GuidingStopped { t: now });
            }

            if g.state.is_capturing() {
                g.set_state(GuiderState::Stopped);
            }

            g.settle.cancel();
            g.end_dec_both_ways();
            g.recenter.cancel();
            g.calibration_process = None;
            g.cancel_play_probe();
            g.clear_requests();
            let code = if g.state == GuiderState::Failed {
                g.last_error
                    .as_ref()
                    .map_or(GuideErrorCode::Internal, |e| e.code)
            } else {
                GuideErrorCode::None
            };
            g.complete_pending(SettleResult::failed(
                code,
                Some("guiding stopped".to_owned()),
            ));
            g.on_loop_ended_for_coach(cancelled);
            g.flush_events();
            let now = g.clock.utc_now();
            g.emit(GuiderEvent::LoopingExposuresStopped { t: now });
            g.drain_published_events();
        });
    }

    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# loop")]
    async fn loop_body(self: &Arc<Self>, ct: &CancellationToken) {
        while !ct.is_cancelled() {
            let step = self.with_inner(|g| {
                self.drain_commands(g);
                // commands of a forced start were drained by this loop: no restart needed when it
                // ends
                lock(&self.loop_ctl).forced_restart = false;

                if !g.state.is_capturing() {
                    return LoopStep::Stop;
                }

                if g.full_pause && g.state == GuiderState::Paused {
                    g.cycle_timer.discard();
                    return LoopStep::PauseDelay;
                }

                let snapshot = g.safe_snapshot();
                g.handle_mount_state(&snapshot);
                if !g.state.is_capturing() {
                    return LoopStep::Stop;
                }

                g.cycle_timer
                    .capture_starting(g.clock.utc_now(), g.settings.exposure_ms);
                let req = CaptureRequest {
                    exposure_ms: g.settings.exposure_ms,
                    binning: g.settings.binning,
                    subframe: IntRect::EMPTY,
                    gain: g.settings.gain,
                    offset: g.settings.offset,
                };
                LoopStep::Capture(req, snapshot)
            });

            let (req, snapshot) = match step {
                LoopStep::Stop => break,
                LoopStep::PauseDelay => {
                    if self
                        .clock
                        .delay(Duration::from_millis(500), ct)
                        .await
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                LoopStep::Capture(req, snapshot) => (req, snapshot),
            };

            let raw = match self.camera.capture(req, ct).await {
                Ok(f) => {
                    let now = self.clock.utc_now();
                    self.with_inner(|g| {
                        g.cycle_timer.frame_ready(now);
                        g.camera_retry.success();
                    });
                    f
                }
                Err(_) if ct.is_cancelled() => break,
                Err(e) => {
                    let message = match &e {
                        GuideCameraError::Failed(m) => m.clone(),
                        GuideCameraError::Cancelled => e.to_string(),
                    };
                    let action = self.with_inner(|g| {
                        g.cycle_timer.discard();
                        g.handle_camera_failure(&message)
                    });
                    match action {
                        CameraFailureAction::Retry => continue,
                        CameraFailureAction::Fail => break,
                        CameraFailureAction::Reconnect => {
                            match self.camera.reconnect(ct).await {
                                Ok(()) => {}
                                Err(_) if ct.is_cancelled() => break,
                                Err(re) => {
                                    let m = match &re {
                                        GuideCameraError::Failed(m) => m.clone(),
                                        GuideCameraError::Cancelled => re.to_string(),
                                    };
                                    self.with_inner(|g| {
                                        g.alert(GuideErrorCode::CameraCaptureFailed, Some(m));
                                    });
                                }
                            }
                            continue;
                        }
                    }
                }
            };

            let sw = Instant::now();
            let job = self.with_inner(|g| {
                let (mut frame, preprocess) = g.preprocessor.process_with_info(raw);
                g.frame_number += 1;
                frame.frame_number = g.frame_number;
                g.frame_width = frame.width;
                g.frame_height = frame.height;
                let frame = Arc::new(frame);

                self.drain_commands(g);
                g.begin_frame();
                g.incidents.frame_captured(&frame, &snapshot, preprocess);
                let job = g.process_frame_core(&frame, &snapshot, sw);
                if job.is_none() {
                    g.end_frame(true);
                }
                job
            });

            let Some(job) = job else {
                continue;
            };

            let errors = self.issue_pulses(&job, sw, ct).await;
            match errors {
                None => {
                    // cancelled while pulsing (C# rethrows the cancellation)
                    self.with_inner(|g| g.end_frame(false));
                    break;
                }
                Some((errors, measurements)) => {
                    self.with_inner(|g| {
                        g.pulses_sent(&job.pulses, errors);
                        g.attach_pulse_measurements(measurements);
                        g.end_frame(true);
                    });
                }
            }
        }
    }

    /// The asynchronous part of C# `IssuePulsesAsync`: outcomes and timings for issued pulses,
    /// or `None` when the loop was cancelled.
    async fn issue_pulses(
        &self,
        job: &PulseJob,
        frame_arrived: Instant,
        ct: &CancellationToken,
    ) -> Option<(Vec<Option<PulseError>>, PulseMeasurements)> {
        let pulses = &job.pulses;
        let mut errors: Vec<Option<PulseError>> = vec![None; pulses.len()];
        let mut measurements = PulseMeasurements {
            samples: Vec::with_capacity(pulses.len()),
            ..PulseMeasurements::default()
        };
        if job.simultaneous && self.output.supports_simultaneous_pulses() && pulses.len() > 1 {
            let results = futures::future::join_all(
                pulses
                    .iter()
                    .map(|p| self.timed_pulse(*p, frame_arrived, ct)),
            )
            .await;
            for (error, attempt) in errors.iter_mut().zip(results) {
                *error = measurements.record(attempt);
            }
            if ct.is_cancelled() && errors.iter().any(Option::is_some) {
                return None;
            }
        } else {
            for (i, pulse) in pulses.iter().enumerate() {
                let attempt = self.timed_pulse(*pulse, frame_arrived, ct).await;
                if let Some(error) = measurements.record(attempt) {
                    if ct.is_cancelled() {
                        return None;
                    }
                    let fatal = !matches!(error, PulseError::Rejected(_));
                    errors[i] = Some(error.clone());
                    if fatal {
                        // the output failed: the pulses after it are not sent either
                        for e in errors.iter_mut().skip(i + 1) {
                            *e = Some(error.clone());
                        }
                        break;
                    }
                }
            }
        }

        Some((errors, measurements))
    }

    async fn timed_pulse(
        &self,
        pulse: PulseCommand,
        frame_arrived: Instant,
        ct: &CancellationToken,
    ) -> PulseAttempt {
        let issued = Instant::now();
        let result = self
            .output
            .pulse(pulse.direction, pulse.duration_ms, ct)
            .await;
        let returned = Instant::now();
        PulseAttempt {
            issued_after_frame_ms: issued.duration_since(frame_arrived).as_secs_f64() * 1000.0,
            sample: GuidePulseTiming {
                commanded_ms: pulse.duration_ms.unsigned_abs(),
                elapsed_ms: result
                    .is_ok()
                    .then(|| returned.duration_since(issued).as_secs_f64() * 1000.0),
            },
            error: result.err(),
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_owned()
    }
}

fn pulse_error_message(e: &PulseError) -> String {
    match e {
        PulseError::Rejected(m) | PulseError::Failed(m) => m.clone(),
        PulseError::Cancelled => e.to_string(),
    }
}

// ------------------------------------------------------------------------- loop-side methods

impl GuiderInner {
    /// C# `SafeSnapshot`.
    fn safe_snapshot(&self) -> MountSnapshot {
        let mount = self.mount.clone();
        std::panic::catch_unwind(AssertUnwindSafe(|| mount.snapshot()))
            .unwrap_or_else(|_| unknown_mount())
    }

    fn now(&self) -> Time {
        self.clock.utc_now()
    }

    fn request_auto_select(&mut self) {
        self.auto_select_requested = true;
        self.auto_select_attempts_left = self.settings.auto_select_attempts.max(1);
    }

    fn start_guiding_command(&mut self, op: PendingOperation, force_calibration: bool) {
        if self.state.is_guiding_active() && !force_calibration && self.state != GuiderState::Paused
        {
            // already guiding: PHD2 just settles again
            let settle = op.settle;
            self.replace_pending(op);
            self.begin_settle(settle);
            return;
        }

        self.replace_pending(op);
        if self.state.is_guiding_active() || self.state == GuiderState::Calibrating {
            // restart (forced recalibration, or resume from pause/lost star): stop the current
            // run first
            self.stop_run_core();
        }

        self.force_calibration = force_calibration;
        self.start_guiding_requested = true;
        self.reset_rotator_wait();
        if matches!(
            self.state,
            GuiderState::Stopped
                | GuiderState::Failed
                | GuiderState::Paused
                | GuiderState::Selected
        ) {
            self.reset_guiding_runtime();
            self.set_state(GuiderState::Looping);
        }

        if !self.tracker.is_locked() && self.state == GuiderState::Looping {
            self.request_auto_select();
        }
    }

    fn pause_core(&mut self, full: bool) {
        if !self.state.is_guiding_active() {
            return;
        }

        self.full_pause = full;
        self.user_paused = true;
        if self.state != GuiderState::Paused {
            self.corrector.guiding_paused();
            self.pulse_model.interrupt(true);
            self.set_state(GuiderState::Paused);
            let now = self.now();
            self.emit(GuiderEvent::Paused {
                t: now,
                reason: if full { "full" } else { "guiding" }.to_owned(),
            });
        }
    }

    fn resume_command(&mut self) {
        self.full_pause = false;
        self.user_paused = false;
        if self.needs_restart_after_move {
            // the mount moved far while paused: select a new star and lock on it without
            // recalibrating
            self.needs_restart_after_move = false;
            self.mount_watch.clear_explicit_resume();
            self.auto_paused = false;
            self.tracker.invalidate_current_position(true);
            self.lock_position = GuidePoint::INVALID;
            self.start_guiding_requested = true;
            self.request_auto_select();
            self.set_state(GuiderState::Looping);
            return;
        }

        if self.state == GuiderState::Paused && !self.auto_paused {
            self.resume_core();
        }
    }

    /// Clears pending start/select requests (stale requests must never start calibration later).
    fn clear_requests(&mut self) {
        self.start_guiding_requested = false;
        self.auto_select_requested = false;
        self.force_calibration = false;
        self.cancel_manual_select();
    }

    fn cancel_manual_select(&mut self) {
        if let Some((_, tx)) = self.manual_select.take() {
            let _ = tx.send(StarSelectionResult::failed(
                StarSelectionError::Cancelled,
                StarSnapshot::zero(),
            ));
        }
    }

    /// Stops the current guiding/calibration run (without touching the pending operation) so it
    /// can be restarted.
    fn stop_run_core(&mut self) {
        self.corrector.guiding_stopped();
        self.pulse_model.interrupt(true);
        self.settle.cancel();
        self.end_dec_both_ways();
        self.recenter.cancel();
        self.calibration_process = None;
        self.cancel_play_probe();
        self.full_pause = false;
        self.user_paused = false;
        let now = self.now();
        self.emit(GuiderEvent::GuidingStopped { t: now });
        self.set_state(if self.tracker.is_locked() {
            GuiderState::Selected
        } else {
            GuiderState::Looping
        });
    }

    fn handle_camera_failure(&mut self, message: &str) -> CameraFailureAction {
        let action = self.camera_retry.failure();
        match action {
            CameraFailureAction::Retry => {
                self.alert(
                    GuideErrorCode::CameraCaptureFailed,
                    Some(message.to_owned()),
                );
            }
            CameraFailureAction::Reconnect => {
                self.alert(GuideErrorCode::CameraReconnecting, Some(message.to_owned()));
            }
            CameraFailureAction::Fail => {
                self.fail(GuideErrorCode::CameraFailed, Some(message.to_owned()));
            }
        }
        action
    }

    /// Start of C# `ProcessFrameAsync`: events are delivered after the correction went out.
    fn begin_frame(&mut self) {
        self.defer_events = true;
        self.begin_incident_frame();
    }

    fn attach_pulse_measurements(&mut self, measurements: PulseMeasurements) {
        for event in self.deferred_events.iter_mut().rev() {
            if let Outgoing::Event(GuiderEvent::GuideStep(step)) = event {
                step.timing.frame_to_pulse_ms = measurements.first_issue_ms;
                step.timing.pulses = measurements.samples;
                break;
            }
        }
    }

    /// End of C# `ProcessFrameAsync` (its `finally`).
    fn end_frame(&mut self, processed: bool) {
        self.end_incident_frame(processed);
        self.drain_published_events();
        self.defer_events = false;
        self.flush_events();
    }

    /// C# `ProcessFrameCoreAsync` up to the pulses: the pulses to send, if any.
    fn process_frame_core(
        &mut self,
        frame: &Arc<GuideFrame>,
        snapshot: &MountSnapshot,
        sw: Instant,
    ) -> Option<PulseJob> {
        let now = self.now();
        self.pending_correction = None;
        self.pulse_model.frame = false;

        let (result, pulses) = match self.state {
            GuiderState::Looping | GuiderState::Selected => {
                self.looping_frame(frame, snapshot, now)
            }
            GuiderState::Calibrating => {
                let (r, p) = self.calibrating_frame(frame, snapshot, now);
                (Some(r), p)
            }
            GuiderState::Guiding
            | GuiderState::LostLock
            | GuiderState::Reacquiring
            | GuiderState::Paused => {
                let (r, p) = self.guiding_frame(frame, snapshot, now, sw);
                (Some(r), p)
            }
            GuiderState::Stopped | GuiderState::Failed => (None, Vec::new()),
        };

        self.note_frame_result(result.as_ref());
        self.cycle_timer.processed(self.now());

        let processing_ms = sw.elapsed().as_secs_f64() * 1000.0;
        let elapsed = Duration::from_millis(u64::try_from(self.clock.elapsed_ms()).unwrap_or(0));
        let (verdict, median_ms) = self.slow_processing.record(elapsed, processing_ms);
        match verdict {
            SlowProcessingVerdict::SlowMedian => {
                let limit = self.settings.safety.slow_processing_ms;
                self.alert(
                    GuideErrorCode::FrameProcessingSlow,
                    Some(format!(
                        "median {median_ms:.0} ms over the last minute, limit {limit:.0} ms"
                    )),
                );
            }
            SlowProcessingVerdict::SlowFrame => {
                let more = self.slow_processing.unreported_slow_frames();
                let detail = if more == 0 {
                    format!("{processing_ms:.0} ms")
                } else {
                    format!(
                        "{processing_ms:.0} ms; {more} more slow frame{} since the last note, up to {:.0} ms",
                        if more == 1 { "" } else { "s" },
                        self.slow_processing.unreported_max_ms()
                    )
                };
                self.alert(GuideErrorCode::SlowGuideFrame, Some(detail));
            }
            SlowProcessingVerdict::None => {}
        }

        if self.settings.frame_event_interval > 0
            && frame.frame_number % i64::from(self.settings.frame_event_interval) == 0
        {
            let stars = result.as_ref().map_or_else(Vec::new, to_star_infos);
            let lock_position = self.lock_position;
            self.emit(GuiderEvent::FrameReady {
                t: now,
                frame: frame.clone(),
                stars,
                lock_position,
            });
        }

        if !pulses.is_empty() && self.state.is_capturing() {
            // the snapshot was taken before the exposure: never pulse a mount that started
            // slewing/parked meanwhile
            if MountStateWatcher::evaluate(&self.safe_snapshot()) != MountPauseReason::None {
                self.coach_pulses_dropped();
                self.pulse_model.interrupt(true);
                self.play_model_pulses_not_sent();
                return None;
            }

            self.incidents.frame_pulses(&pulses);
            self.cycle_timer.pulses_starting(self.now());
            return Some(PulseJob {
                pulses,
                simultaneous: self.settings.simultaneous_pulses,
            });
        }

        None
    }

    /// The rest of C# `ProcessFrameCoreAsync` (and the synchronous tail of `IssuePulsesAsync`)
    /// once the pulses went out.
    fn pulses_sent(&mut self, pulses: &[PulseCommand], errors: Vec<Option<PulseError>>) {
        let mut sent: Vec<PulseCommand> = Vec::with_capacity(pulses.len());
        let mut failure: Option<String> = None;
        for (p, e) in pulses.iter().zip(errors) {
            match e {
                None => sent.push(*p),
                Some(PulseError::Rejected(m)) => {
                    // the output works, the mount did not move: not a step towards giving up
                    self.pulse_rejected(&m);
                }
                Some(other) => {
                    if failure.is_none() {
                        failure = Some(pulse_error_message(&other));
                    }
                }
            }
        }

        if let Some(f) = failure {
            self.alert(GuideErrorCode::PulseOutputFailed, Some(f.clone()));
            self.pulse_failures += 1;
            if self.pulse_failures >= self.settings.max_pulse_failures {
                self.fail(GuideErrorCode::MountDisconnected, Some(f));
            }
        } else if !sent.is_empty() {
            self.pulse_failures = 0;
        }

        self.cycle_timer.pulses_done(self.now());

        // per axis: a rejected RA pulse leaves the Dec pulse sent, its correction applied and the
        // Dec gear tracked
        let ra_sent = sent.iter().any(|p| p.direction.axis() == GuideAxis::Ra);
        let dec_sent = sent.iter().any(|p| p.direction.axis() == GuideAxis::Dec);
        if let Some((ra_px, dec_px)) = self.pending_correction
            && !sent.is_empty()
        {
            self.corrector.corrections_applied(
                if ra_sent { ra_px } else { 0.0 },
                if dec_sent { dec_px } else { 0.0 },
            );
            if dec_sent {
                self.dec_direction.dec_drift.correction_applied(dec_px);
            }
        }

        if sent.len() == pulses.len() {
            self.pulse_model_pulses_sent(pulses);
        } else {
            // a Dec pulse the pulse model does not see moved the gear
            self.pulse_model.interrupt(dec_sent);
            if pulses
                .iter()
                .any(|p| p.direction.axis() == GuideAxis::Dec && !sent.contains(p))
            {
                self.play_model_pulses_not_sent();
            }
        }
    }

    // --------------------------------------------------------- looping / selection / calibration

    fn looping_frame(
        &mut self,
        frame: &GuideFrame,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> (Option<MultiStarFrameResult>, Vec<PulseCommand>) {
        let mut pulses = Vec::new();
        self.emit(GuiderEvent::LoopingExposures {
            t: now,
            frame: frame.frame_number,
        });

        if let Some((position, tx)) = self.manual_select.take() {
            // then tracked on this frame too: the overlay shows the new stars at once, a failed
            // choice keeps the old star
            let selected = self.select_star_core(frame, position, now);
            if selected.success() {
                self.note_star_rotator_angle(snapshot);
            }

            let _ = tx.send(selected);
        }

        // a rotator that turns the guide camera: wait until it stopped, and select a new star
        // after it turned
        if self.start_guiding_requested && !self.rotator_allows_start(snapshot, now) {
            return (None, pulses);
        }

        if self.auto_select_requested {
            let edge = if self.calibration.is_none() {
                self.calibration_distance_px(snapshot)
            } else {
                0
            };
            let sel = self.tracker.auto_select(frame, IntRect::EMPTY, edge);
            if sel.success {
                self.auto_select_requested = false;
                self.note_star_rotator_angle(snapshot);
                self.last_good_mass = sel.primary.mass;
                self.last_good_snr = sel.primary.snr;
                self.emit(GuiderEvent::StarSelected {
                    t: now,
                    x: sel.primary.position.x,
                    y: sel.primary.position.y,
                });
                self.set_lock_position_core(sel.lock_position());
                self.set_state(GuiderState::Selected);
            } else {
                self.auto_select_attempts_left -= 1;
                if self.auto_select_attempts_left <= 0 {
                    self.auto_select_requested = false;
                    self.alert(GuideErrorCode::NoStarFound, None);
                    if self.start_guiding_requested {
                        self.start_guiding_requested = false;
                        self.complete_pending(SettleResult::failed(
                            GuideErrorCode::NoStarFound,
                            None,
                        ));
                    }
                }
            }

            return (None, pulses);
        }

        if !self.tracker.is_locked() && self.state == GuiderState::Looping {
            return (None, pulses);
        }

        let r = self
            .tracker
            .process_frame(frame, self.lock_position, TrackerState::LOOPING, now);
        if r.star_found() {
            self.last_star_position = r.primary.position;
            self.last_good_mass = r.primary.mass;
            self.last_good_snr = r.primary.snr;
        } else if self.start_guiding_requested {
            // lost the selected star before guiding started: select again
            self.request_auto_select();
            return (Some(r), pulses);
        }

        if self.start_guiding_requested && r.star_found() {
            self.start_guiding_requested = false;

            // a star kept from before (e.g. after a failure or a slew) may not be the one its
            // secondaries belong to
            self.refresh_secondaries(frame, false);
            pulses = self.begin_guiding(r.primary.position, snapshot, now);
        }

        (Some(r), pulses)
    }

    fn select_star_core(
        &mut self,
        frame: &GuideFrame,
        position: GuidePoint,
        now: Time,
    ) -> StarSelectionResult {
        let sel = self.tracker.select_star(frame, position);
        if !sel.success() {
            return sel;
        }

        // the explicit choice replaces a pending automatic selection
        self.auto_select_requested = false;
        self.secondaries_lost_frames = 0;
        self.last_good_mass = sel.primary.mass;
        self.last_good_snr = sel.primary.snr;
        self.emit(GuiderEvent::StarSelected {
            t: now,
            x: sel.primary.position.x,
            y: sel.primary.position.y,
        });
        self.set_lock_position_core(sel.primary.position);
        self.set_state(GuiderState::Selected);
        sel
    }

    /// Extension: finds the secondary stars again around the primary; alerts when it replaced
    /// secondaries that were lost.
    fn refresh_secondaries(&mut self, frame: &GuideFrame, force: bool) {
        self.secondaries_lost_frames = 0;
        let r = self.tracker.refresh_secondary_stars(frame, force);
        if r.replaced && r.before > 0 {
            self.alert(
                GuideErrorCode::SecondaryStarsRefreshed,
                Some(format!(
                    "{} secondary stars (before: {})",
                    r.found, r.before
                )),
            );
        }
    }

    /// Extension: a lost secondary star is only searched at its original offset from the
    /// primary; finds them again after [`SECONDARY_REFRESH_FRAMES`] guiding frames in a row with
    /// the primary found and every measured secondary lost.
    fn check_secondary_stars(&mut self, frame: &GuideFrame, r: &MultiStarFrameResult) {
        if r.outcome != TrackerOutcome::Found {
            // a lost or estimated primary says nothing about the secondaries
            return;
        }

        let mut measured = 0;
        let mut lost = 0;
        for s in &r.stars {
            if s.index == 0 {
                continue;
            }

            match s.status {
                TrackedStarStatus::Lost => {
                    lost += 1;
                    measured += 1;
                }
                TrackedStarStatus::Used
                | TrackedStarStatus::Miss
                | TrackedStarStatus::ReferenceReset
                | TrackedStarStatus::Resnapped => measured += 1,
                _ => {}
            }
        }

        if measured == 0 {
            // not measured this frame (settling, stabilising, paused, single star)
            return;
        }

        if lost < measured {
            self.secondaries_lost_frames = 0;
            return;
        }

        self.secondaries_lost_frames += 1;
        if self.secondaries_lost_frames >= SECONDARY_REFRESH_FRAMES {
            self.refresh_secondaries(frame, true);
        }
    }

    fn begin_guiding(
        &mut self,
        star_position: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> Vec<PulseCommand> {
        self.note_star_rotator_angle(snapshot);
        self.rotator.wait_since = None;
        let pulses = self.begin_guiding_core(star_position, snapshot, now);

        // a new star after a rotation, with no calibration turned for it
        self.alert_new_star_after_rotation();
        pulses
    }

    fn begin_guiding_core(
        &mut self,
        star_position: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> Vec<PulseCommand> {
        if !self.force_calibration
            && let Some(cal) = self.calibration.clone()
        {
            let adj = self.adjust_calibration(&cal, snapshot);

            // PHD2 Scope::IsCalibrated: with Dec guided, a calibration made with Dec guiding off
            // (no Dec rate) does not count, or every Dec pulse would be 0 ms long
            let lacks_dec = self.settings.dec_guide_mode != DecGuideMode::Off
                && !adj.calibration.has_dec_calibration();
            if adj.is_valid && !lacks_dec {
                self.alert_rotator_turn(&adj);
                if let Some(pulses) = self.start_play_probe(star_position, &adj, snapshot, now) {
                    return pulses;
                }

                self.enter_guiding(star_position, adj, now);
                return Vec::new();
            }

            self.alert(
                GuideErrorCode::CalibrationInvalidated,
                (lacks_dec && adj.is_valid).then(|| {
                    "The calibration was made with Dec guiding off and has no Dec calibration; calibrating again"
                        .to_owned()
                }),
            );
        }

        self.force_calibration = false;
        self.start_calibration(star_position, snapshot, now)
    }

    fn start_calibration(
        &mut self,
        star_position: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> Vec<PulseCommand> {
        self.pulse_model.interrupt(true);
        let optics = self.optics();
        let mut cal = self.settings.calibration.clone();
        cal.max_ra_duration_ms = self.settings.max_ra_duration_ms;
        cal.max_dec_duration_ms = self.settings.max_dec_duration_ms;
        cal.max_move_pixels = self.tracker.search_region();
        cal.dec_guide_mode = self.settings.dec_guide_mode;
        cal.dec_compensation_enabled = self.settings.dec_compensation;
        if self.settings.auto_calibration_step {
            let rec = step_calculator::recommend(
                &optics,
                Some(snapshot),
                step_calculator::DEFAULT_STEPS,
                None,
            );
            cal.step_ms = rec.step_ms;
            cal.distance_px = rec.distance_px;
        }

        let context = CalibrationContext {
            optics,
            previous_calibration: self.calibration.clone(),
            clock: self.clock.clone(),
        };
        let mut process = CalibrationProcess::new(cal, context);
        self.calibration_lost = LostStar::default();
        self.set_state(GuiderState::Calibrating);
        self.emit(GuiderEvent::StartCalibration {
            t: now,
            mount: MOUNT_NAME.to_owned(),
        });
        let u = process.begin(star_position, snapshot);
        self.calibration_process = Some(process);
        match u {
            Ok(u) => self.handle_calibration_update(u, star_position, snapshot, now),
            Err(e) => {
                self.fail(GuideErrorCode::Internal, Some(e.to_string()));
                Vec::new()
            }
        }
    }

    fn calibrating_frame(
        &mut self,
        frame: &GuideFrame,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> (MultiStarFrameResult, Vec<PulseCommand>) {
        if let Some(probe) = self.play_model.probe.take() {
            return self.play_probe_frame(probe, frame, snapshot, now);
        }

        let r = self
            .tracker
            .process_frame(frame, GuidePoint::INVALID, TrackerState::LOOPING, now);
        let pos = if r.star_found() {
            r.primary.position
        } else {
            GuidePoint::INVALID
        };
        if r.star_found() {
            self.calibration_lost = LostStar::default();
            self.last_star_position = pos;
        } else {
            self.emit(GuiderEvent::StarLost(StarLostEvent {
                t: now,
                frame: frame.frame_number,
                time: 0.0,
                star_mass: r.primary.mass,
                snr: r.primary.snr,
                hfd: r.primary.hfd,
                avg_dist: 0.0,
                error_code: r.error_code as i32,
                status: r.status.clone(),
            }));
            if self.calibration_lost.too_long(&self.settings, now) {
                self.fail_calibration(
                    GuideErrorCode::CalibrationFailedStarLost,
                    Some("star lost during calibration".to_owned()),
                    now,
                );
                return (r, Vec::new());
            }
        }

        let Some(process) = self.calibration_process.as_mut() else {
            self.fail(
                GuideErrorCode::Internal,
                Some("calibrating without a calibration process".to_owned()),
            );
            return (r, Vec::new());
        };
        let pulses = match process.update(pos, snapshot) {
            Ok(u) => self.handle_calibration_update(u, pos, snapshot, now),
            Err(e) => {
                self.fail(GuideErrorCode::Internal, Some(e.to_string()));
                Vec::new()
            }
        };
        (r, pulses)
    }

    fn handle_calibration_update(
        &mut self,
        u: CalibrationUpdate,
        star_position: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> Vec<PulseCommand> {
        if let Some(st) = &u.status {
            let mut e = CalibratingEvent::new(now);
            MOUNT_NAME.clone_into(&mut e.mount);
            st.direction.clone_into(&mut e.direction);
            e.distance = st.distance;
            e.dx = st.dx;
            e.dy = st.dy;
            e.position = st.position;
            e.step = st.step_number;
            e.state = st.message.clone().unwrap_or_default();
            e.progress = if u.estimated_total_steps > 0 {
                (f64::from(u.steps_issued) / f64::from(u.estimated_total_steps)).min(1.0)
            } else {
                0.0
            };
            self.emit(GuiderEvent::Calibrating(e));
        }

        for a in u.advisories.iter().filter(|a| a.show_to_user) {
            self.alert(
                GuideErrorCode::CalibrationReturnIncomplete,
                Some(a.message.clone()),
            );
        }

        if u.is_failed() {
            let code = match u.error_code {
                CalibrationErrorCode::DecStarDidNotMove => {
                    GuideErrorCode::CalibrationFailedDecNoMove
                }
                CalibrationErrorCode::BacklashClearingFailed => {
                    GuideErrorCode::CalibrationFailedBacklash
                }
                CalibrationErrorCode::InvalidLockPosition => GuideErrorCode::LockPositionNearEdge,
                CalibrationErrorCode::RaStarDidNotMove | CalibrationErrorCode::None => {
                    GuideErrorCode::CalibrationFailedRaNoMove
                }
            };
            self.fail_calibration(code, u.failure_reason.clone(), now);
            return Vec::new();
        }

        if u.is_complete()
            && let Some(result) = u.result.clone()
        {
            self.calibration = Some(result.clone());
            self.calibration_process = None;
            if let Some(sanity) = &u.sanity
                && sanity.should_alert
                && let Some(issue) = &sanity.reported_issue
            {
                let code = match issue.issue_type {
                    CalibrationIssueType::Steps => GuideErrorCode::CalibrationFewSteps,
                    CalibrationIssueType::Angle => GuideErrorCode::CalibrationNotOrthogonal,
                    CalibrationIssueType::Rates => GuideErrorCode::CalibrationRateRatio,
                    CalibrationIssueType::Different | CalibrationIssueType::None => {
                        GuideErrorCode::CalibrationDecRateChanged
                    }
                };
                self.alert(code, Some(issue.message.clone()));
            }

            self.emit(GuiderEvent::CalibrationComplete {
                t: now,
                mount: MOUNT_NAME.to_owned(),
                calibration: result.clone(),
            });
            self.emit(GuiderEvent::CalibrationUpdated {
                t: now,
                calibration: result.clone(),
                dec_flip_required: self.settings.dec_flip_required,
            });

            // what the Dec algorithm learned with the previous calibration may come from
            // corrections in the wrong direction
            self.corrector.dec_algorithm.reset();
            self.play_model_calibrated(&result, snapshot, now);
            let adj = self.adjust_calibration(&result, snapshot);

            // Dec guiding switched on during a calibration that started with it off: the
            // calibration keeps the mode it started with, so it measured no Dec rate
            if self.settings.dec_guide_mode != DecGuideMode::Off && !result.has_dec_calibration() {
                self.alert(
                    GuideErrorCode::NotCalibrated,
                    Some(
                        "Dec guiding was switched on during the calibration, which was made with Dec guiding off: Dec is not guided until guiding is started again, which calibrates"
                            .to_owned(),
                    ),
                );
            }

            let position = if star_position.is_valid {
                star_position
            } else {
                self.last_star_position
            };
            self.enter_guiding(position, adj, now);
            self.play_model_after_calibration(&result);
            return Vec::new();
        }

        u.pulses.into_iter().filter(|p| p.duration_ms > 0).collect()
    }

    fn fail_calibration(&mut self, code: GuideErrorCode, reason: Option<String>, now: Time) {
        // the Dec play measurement before guiding fails the start as a calibration would, but no
        // calibration failed
        let calibrating = self.play_model.probe.is_none();
        self.calibration_process = None;
        self.cancel_play_probe();
        self.clear_requests();
        self.alert(code, reason.clone());
        if calibrating {
            self.emit(GuiderEvent::CalibrationFailed {
                t: now,
                mount: MOUNT_NAME.to_owned(),
                reason: reason
                    .clone()
                    .unwrap_or_else(|| GuideErrorCatalog::get(code).title),
                code,
            });
        }

        self.set_state(if self.tracker.is_locked() {
            GuiderState::Selected
        } else {
            GuiderState::Looping
        });
        self.complete_pending(SettleResult::failed(code, reason));
    }

    fn adjust_calibration(
        &mut self,
        cal: &CalibrationData,
        snapshot: &MountSnapshot,
    ) -> CalibrationAdjustment {
        let pointing = ScopePointing {
            binning: self.settings.binning,
            pixel_size_um: if self.settings.pixel_size_um > 0.0 {
                self.settings.pixel_size_um
            } else {
                self.camera.pixel_size_um()
            },
            dec_flip_required: self.settings.dec_flip_required,
            dec_compensation_enabled: self.settings.dec_compensation,
            rotator_turns_guide_camera: self.settings.rotator_turns_guide_camera,
            ..ScopePointing::new(*snapshot)
        };
        let adj = adjuster::adjust_for_scope_pointing(cal, &pointing);

        for a in adj.alerts.iter().filter(|a| a.show_to_user) {
            let code = match a.alert_type {
                CalibrationAlertType::GuideSpeedChanged => {
                    GuideErrorCode::CalibrationGuideRateChanged
                }
                CalibrationAlertType::NoPierSideInformation => GuideErrorCode::PierSideUnknown,
                CalibrationAlertType::Flipped => GuideErrorCode::CalibrationFlipped,
                CalibrationAlertType::CalibrationTooFarFromEquator => {
                    GuideErrorCode::CalibrationHighDeclination
                }
                CalibrationAlertType::RotatorPositionUnknown => {
                    GuideErrorCode::CalibrationRotatorUnknown
                }
                _ => GuideErrorCode::CalibrationInvalidated,
            };
            self.alert(code, Some(a.message.clone()));
        }

        if adj.flipped {
            let now = self.now();
            self.emit(GuiderEvent::CalibrationDataFlipped {
                t: now,
                mount: MOUNT_NAME.to_owned(),
            });
        }

        if adj.is_valid && adj.calibration_changed {
            self.calibration = Some(adj.calibration.clone());
            let now = self.now();
            self.emit(GuiderEvent::CalibrationUpdated {
                t: now,
                calibration: adj.calibration.clone(),
                dec_flip_required: self.settings.dec_flip_required,
            });
        }

        adj
    }

    fn use_calibration(&mut self, adj: CalibrationAdjustment) {
        let t = MountTransform::from_calibration(&adj.calibration, Some(adj.effective_x_rate));
        self.calibration = Some(adj.calibration.clone());
        self.transform = Some(t);
        self.tracker.camera_to_mount = Some(Box::new(move |p| t.camera_to_mount(p)));

        // the polar alignment estimate (Barrett: drift / cos δ) needs the declination guided at;
        // the adjusted calibration keeps the one it was made at
        self.stats.declination_deg = self.safe_snapshot().declination_deg.or_else(|| {
            adj.calibration
                .declination
                .map(|d| d * 180.0 / std::f64::consts::PI)
        });
        self.adjustment = Some(adj);
    }

    fn enter_guiding(&mut self, star_position: GuidePoint, adj: CalibrationAdjustment, now: Time) {
        let flipped = adj.flipped;
        self.clear_requests();
        self.use_calibration(adj);
        self.reset_guiding_runtime();
        self.corrector.guiding_started();
        self.non_finite_frames = 0;
        self.corrector.set_guiding_enabled(true, now);
        self.reset_dec_direction("guiding started");
        self.stats.start(now);
        self.guide_start = now;
        self.reset_live_hints();
        self.dither_planner.reset_spiral();
        self.set_lock_position_core(star_position);
        self.set_state(GuiderState::Guiding);
        self.start_pulse_model();
        self.emit(GuiderEvent::StartGuiding { t: now });
        self.emit_pulse_model_in_use(now);

        if flipped
            && self.settings.verify_dec_after_flip
            && self.settings.dec_guide_mode != DecGuideMode::Off
        {
            self.dec_flip.start();
            self.flip_time = Some(now);
            self.flip_inverted = false;
        }

        // a start, or a dither whose run the rotator stopped, settles on the star guiding starts
        // with
        if let Some(p) = &self.pending {
            let (kind, settle) = (p.kind, p.settle);
            if kind == PendingKind::Dither {
                self.begin_dec_both_ways();
            }

            self.begin_settle(settle);
        }
    }

    fn reset_guiding_runtime(&mut self) {
        self.end_dec_both_ways();
        self.secondaries_lost_frames = 0;
        self.runaway.reset();
        self.response.reset();
        self.reacquire.reset();
        self.recenter.cancel();
        self.dec_flip.reset();
        self.pulse_failures = 0;
        self.auto_paused = false;
        self.user_paused = false;
        self.needs_restart_after_move = false;
        self.lost_timeout_alerted = false;
        self.mount_watch.clear_explicit_resume();
        self.tracker.distances.need_reset = true;
    }

    // --------------------------------------------------------------------------------- guiding

    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# GuidingFrame")]
    fn guiding_frame(
        &mut self,
        frame: &GuideFrame,
        snapshot: &MountSnapshot,
        now: Time,
        sw: Instant,
    ) -> (MultiStarFrameResult, Vec<PulseCommand>) {
        let mut pulses: Vec<PulseCommand> = Vec::new();
        let paused = self.state == GuiderState::Paused || self.auto_paused;
        let ra_only = self.corrector.dec_guide_mode() == DecGuideMode::Off;
        let measuring = self.is_coach_measuring();

        let ts = TrackerState {
            is_guiding: true,
            is_settling: self.settle.is_active(),
            is_paused: paused,
            ra_only,
            guiding_enabled: !paused && !measuring,
        };
        let r = self
            .tracker
            .process_frame(frame, self.lock_position, ts, now);
        self.check_secondary_stars(frame, &r);
        let Some(t) = self.transform else {
            self.fail(
                GuideErrorCode::NotCalibrated,
                Some("no calibration while guiding".to_owned()),
            );
            return (r, pulses);
        };

        let mut corr: Option<GuideCorrection> = None;
        let mut recenter_move = false;
        self.pulse_model.frame = true;
        self.pulse_model.rates = (t.x_rate, t.y_rate);
        let mut rates = self.pulse_rates(&t);

        // An offset that is not a finite number: defensive, skipped like a rejected jump.
        let mount_ofs = if r.star_found() && r.has_offset() {
            t.camera_to_mount(r.camera_offset)
        } else {
            GuidePoint::INVALID
        };
        let non_finite_offset = r.star_found()
            && r.has_offset()
            && !(r.camera_offset.x.is_finite()
                && r.camera_offset.y.is_finite()
                && mount_ofs.x.is_finite()
                && mount_ofs.y.is_finite());
        if non_finite_offset {
            self.response.no_pulse();
            self.pulse_model.interrupt(paused || measuring);
            self.tracker.distances.need_reset = true;
            self.report_fault(
                "Guider.NonFiniteOffset",
                "ArithmeticException",
                &format!(
                    "non-finite mount offset ({}, {}) from the camera offset ({}, {})",
                    mount_ofs.x, mount_ofs.y, r.camera_offset.x, r.camera_offset.y
                ),
            );

            // a lasting cause would otherwise leave the guider "guiding" without corrections
            self.non_finite_frames += 1;
            if self.non_finite_frames >= MAX_NON_FINITE_FRAMES {
                self.fail(
                    GuideErrorCode::Internal,
                    Some(format!(
                        "{} frames without a usable offset (not a finite number) since the last good one",
                        self.non_finite_frames
                    )),
                );
                return (r, pulses);
            }
        } else if r.star_found() && r.has_offset() {
            self.non_finite_frames = 0;
            if self.reacquire.is_active() {
                self.reacquire.reset();
                self.alert(GuideErrorCode::StarReacquired, None);

                // whatever moved the star away may have moved the mount
                self.dec_direction.dec_drift.break_segment();
            }

            if matches!(self.state, GuiderState::LostLock | GuiderState::Reacquiring) {
                self.set_state(GuiderState::Guiding);
            }

            if r.outcome == TrackerOutcome::Found {
                self.last_good_mass = r.primary.mass;
                self.last_good_snr = r.primary.snr;
                self.last_star_position = r.primary.position;
            }

            let sigma =
                MeasurementUncertainty::frame_sigma_px(&r, self.tracker.finder_options.find_mode);
            if measuring {
                // guiding output is off (a coach measurement, M7)
                self.dec_direction.dec_drift.break_segment();
                self.pulse_model.frame = false;
                self.pulse_model.interrupt(true);
                pulses = self.on_coach_measurement_frame(
                    frame, &r, &t, mount_ofs, snapshot, now, sw, ra_only,
                );
                return (r, pulses);
            }

            // judge the previous frame's large pulse
            if self.response.evaluate(mount_ofs.x, mount_ofs.y) {
                self.fail(GuideErrorCode::MountNotResponding, None);
                return (r, pulses);
            }

            if paused {
                self.pulse_model.interrupt(true);
            } else {
                // a completed dither window may change the pulse model: the rates follow at once
                self.pulse_model_frame_measured(mount_ofs.x, mount_ofs.y, now);
                rates = self.pulse_rates(&t);
                let settling = self.settle.is_active() || self.recenter.is_active();
                self.update_dec_direction(now, mount_ofs.y, settling);
                if self.recenter.is_active() {
                    if let Some((step, done)) = self.recenter.next_step() {
                        corr = self.corrector.move_offset(
                            step.x,
                            step.y,
                            rates.0,
                            rates.1,
                            MoveOptions::RECOVERY_MOVE,
                            now,
                        );
                        self.corrector.direct_move_applied(step.x, step.y);
                        if done {
                            self.tracker.distances.need_reset = true;
                        }

                        recenter_move = true;
                    }
                } else {
                    let settling = self.settle.is_active();
                    self.prepare_algorithms(settling, snapshot, sigma);
                    corr = Some(self.corrector.guide_step(
                        mount_ofs.x,
                        mount_ofs.y,
                        rates.0,
                        rates.1,
                        now,
                    ));
                    self.backlash_step_done(now);
                }
            }

            if let Some(c) = &corr {
                for a in &c.alerts {
                    self.alert(GuideErrorCode::PulseLimitReached, Some(a.message.clone()));
                }

                let mut corr_pulses: Vec<PulseCommand> = c
                    .pulses
                    .iter()
                    .copied()
                    .filter(|p| p.duration_ms > 0)
                    .collect();
                if recenter_move {
                    // recovery moves bypass the algorithms and the limiter: never exceed the max
                    // pulse
                    for p in &mut corr_pulses {
                        let max = if p.direction.axis() == GuideAxis::Ra {
                            self.settings.max_ra_duration_ms
                        } else {
                            self.settings.max_dec_duration_ms
                        };
                        p.duration_ms = p.duration_ms.min(max);
                    }
                }

                if self.dec_flip.is_active() {
                    let dec_pulse = corr_pulses
                        .iter()
                        .find(|p| p.direction.axis() == GuideAxis::Dec)
                        .copied();
                    let check = self.dec_flip.observe(mount_ofs.y, dec_pulse, rates.1);
                    if check.verdict == DecFlipVerdict::InvertDec {
                        self.invert_dec_after_flip(now);
                        corr_pulses.retain(|p| p.direction.axis() != GuideAxis::Dec);
                    }
                }

                if recenter_move {
                    self.response.no_pulse();
                } else {
                    let dec_observed = self.dec_flip.is_active();
                    let ra_ms = signed_ms(c.ra_duration, c.ra_direction);
                    let dec_ms = if dec_observed {
                        0
                    } else {
                        signed_ms(c.dec_duration, c.dec_direction)
                    };
                    let (verdict, axis) = self.runaway.record(
                        now,
                        mount_ofs.x,
                        ra_ms,
                        if dec_observed { 0.0 } else { mount_ofs.y },
                        dec_ms,
                    );
                    let within_flip_window = self.flip_time.is_some_and(|ft| {
                        ticks_between(now, ft) < duration_ticks(FLIP_RUNAWAY_WINDOW)
                    });
                    if verdict == SafetyVerdict::Runaway
                        && axis == Some(GuideAxis::Dec)
                        && self.runaway.cause() == Some(RunawayCause::ErrorGrowing)
                        && within_flip_window
                        && !self.flip_inverted
                        && self.settings.verify_dec_after_flip
                    {
                        // shortly after a meridian flip a Dec error that keeps growing is almost
                        // certainly a wrong Dec-flip setting: invert Dec once instead of stopping
                        self.invert_dec_after_flip(now);
                        corr_pulses.retain(|p| p.direction.axis() != GuideAxis::Dec);
                        self.runaway.reset();
                    } else if verdict == SafetyVerdict::Runaway {
                        // what the axis' algorithm learned while the corrections ran away does
                        // not describe the mount
                        if axis == Some(GuideAxis::Dec) {
                            self.corrector.dec_algorithm.reset();
                        } else {
                            self.corrector.ra_algorithm.reset();
                        }
                        let name = if axis == Some(GuideAxis::Dec) {
                            "Dec"
                        } else {
                            "Ra"
                        };
                        self.fail(
                            GuideErrorCode::RunawayDetected,
                            Some(format!("{name} axis")),
                        );
                        return (r, pulses);
                    }

                    // judged on RA only: Dec pulses may legitimately be absorbed by backlash
                    if c.ra_duration > 0 {
                        self.response
                            .pulse_issued(GuideAxis::Ra, mount_ofs.x, -c.ra_correction_px);
                    } else {
                        self.response.no_pulse();
                    }
                }

                pulses = corr_pulses;
                self.pending_correction = Some(
                    self.corrector
                        .correction_of_step(c, &pulses, rates.0, rates.1),
                );
                let excluded = self.settle.is_active() || recenter_move;
                self.stats.add(GuideStepSample::from_correction(
                    c,
                    now,
                    Some(r.primary.snr),
                    Some(r.stars_used),
                    excluded,
                ));
                self.last_stats = Some(self.stats.get_snapshot(now));
                if !self.settle.is_active() && !recenter_move {
                    self.on_live_hint_step(c, &r, now);
                }
            }

            self.emit_algorithm_notes(now);
            self.emit_play_model_learned(now);

            // the pulses as sent: a recenter pulse is clamped to the max pulse after the
            // corrector computed it
            let ra_sent_ms: i32 = pulses
                .iter()
                .filter(|p| p.direction.axis() == GuideAxis::Ra)
                .map(|p| p.duration_ms)
                .sum();
            let dec_sent_ms: i32 = pulses
                .iter()
                .filter(|p| p.direction.axis() == GuideAxis::Dec)
                .map(|p| p.duration_ms)
                .sum();
            let mut e = GuideStepEvent::new(now);
            e.frame = frame.frame_number;
            e.time = seconds_between(now, self.guide_start);
            MOUNT_NAME.clone_into(&mut e.mount);
            e.dx = r.camera_offset.x;
            e.dy = r.camera_offset.y;
            e.ra_distance_raw = mount_ofs.x;
            e.dec_distance_raw = mount_ofs.y;
            e.ra_distance_guide = corr.as_ref().map_or(0.0, |c| c.ra_distance_guide);
            e.dec_distance_guide = corr.as_ref().map_or(0.0, |c| c.dec_distance_guide);
            e.ra_duration = ra_sent_ms;
            e.ra_direction = if ra_sent_ms > 0 {
                corr.as_ref().map(|c| c.ra_direction)
            } else {
                None
            };
            e.dec_duration = dec_sent_ms;
            e.dec_direction = if dec_sent_ms > 0 {
                corr.as_ref().map(|c| c.dec_direction)
            } else {
                None
            };
            e.ra_limited = corr.as_ref().is_some_and(|c| c.ra_limited);
            e.dec_limited = corr.as_ref().is_some_and(|c| c.dec_limited);
            e.star_mass = r.primary.mass;
            e.snr = r.primary.snr;
            e.hfd = r.primary.hfd;
            e.avg_dist = self
                .tracker
                .distances
                .current_error(ra_only, now.as_millisecond());
            e.error_code = r.error_code as i32;
            e.pixel_scale = self.pixel_scale;
            e.lock_position = self.lock_position;
            e.star_position = r.primary.position;
            e.stars_used = r.stars_used;
            e.primary_estimated = r.is_estimated();
            e.measurement_sigma_px = sigma;
            e.ra_noise_factor = as_predictive(self.corrector.ra_algorithm.as_ref())
                .map(PredictiveAlgorithm::last_noise_factor);
            e.dec_noise_factor = as_predictive(self.corrector.dec_algorithm.as_ref())
                .map(PredictiveAlgorithm::last_noise_factor);
            e.is_settling = self.settle.is_active();
            e.is_recenter_move = recenter_move;
            e.stars = to_star_infos(&r);
            e.timing.processing_ms = sw.elapsed().as_secs_f64() * 1000.0;
            self.emit(GuiderEvent::GuideStep(e));

            if r.is_estimated() {
                let info = GuideErrorCatalog::get(GuideErrorCode::PrimaryEstimatedFromSecondaries);
                self.emit(GuiderEvent::Alert(super::events::AlertEvent {
                    t: now,
                    code: GuideErrorCode::PrimaryEstimatedFromSecondaries,
                    severity: GuideErrorSeverity::Info,
                    message: info.title,
                    detail: None,
                    incident_id: None,
                }));
            }

            self.on_coach_observe_frame(
                frame,
                &r,
                &t,
                mount_ofs,
                snapshot,
                now,
                corr.as_ref(),
                recenter_move,
            );
        } else if r.outcome == TrackerOutcome::JumpRejected {
            self.response.no_pulse();
            self.pulse_model.interrupt(false);
        } else {
            self.response.no_pulse();
            self.pulse_model.interrupt(false);
            pulses = self.handle_star_lost(frame, &r, now, paused, &t);
            if !self.state.is_capturing() {
                return (r, pulses);
            }

            self.on_coach_star_lost_frame(frame, &r, &t, snapshot, now);
        }

        self.update_settle(now, ra_only);
        (r, pulses)
    }

    fn handle_star_lost(
        &mut self,
        frame: &GuideFrame,
        r: &MultiStarFrameResult,
        now: Time,
        paused: bool,
        t: &MountTransform,
    ) -> Vec<PulseCommand> {
        let mut pulses = Vec::new();
        let avg_dist = self
            .tracker
            .distances
            .current_error(false, now.as_millisecond());
        self.emit(GuiderEvent::StarLost(StarLostEvent {
            t: now,
            frame: frame.frame_number,
            time: seconds_between(now, self.guide_start),
            star_mass: r.primary.mass,
            snr: r.primary.snr,
            hfd: r.primary.hfd,
            avg_dist,
            error_code: r.error_code as i32,
            status: r.status.clone(),
        }));
        self.stats.add_star_lost(now);

        if paused {
            // paused (by the user or because the mount moves): no reacquire timer, no corrections
            self.reacquire.reset();
            return pulses;
        }

        if !self.reacquire.is_active() {
            self.reacquire
                .star_lost(now, self.last_good_mass, self.last_good_snr);
            self.alert(GuideErrorCode::StarLost, Some(r.status.clone()));
            if self.state == GuiderState::Guiding {
                self.set_state(GuiderState::LostLock);
            }
        } else if self.state == GuiderState::LostLock {
            self.set_state(GuiderState::Reacquiring);
        }

        let (x_rate, y_rate) = self.pulse_rates(t);
        if let Some(deduced) = self.corrector.deduced_step(x_rate, y_rate, now) {
            pulses = deduced
                .pulses
                .into_iter()
                .filter(|p| p.duration_ms > 0)
                .collect();
        }

        match self.reacquire.next(now) {
            Some(ReacquireAction::GiveUp) => {
                pulses = Vec::new();
                if self.settings.safety.stop_on_lost_star_timeout {
                    self.fail(GuideErrorCode::StarReacquireTimeout, None);
                    return pulses;
                }

                // Deviation from the v1 design (reviewed): like PHD2, keep searching after the
                // timeout so guiding recovers by itself when the clouds pass; the timeout raises
                // a critical alert once.
                if !self.lost_timeout_alerted {
                    self.lost_timeout_alerted = true;
                    self.alert(
                        GuideErrorCode::StarReacquireTimeout,
                        Some("still searching".to_owned()),
                    );
                }

                if self.reacquire.full_frame_search_due(now) {
                    self.try_reacquire_full_frame(frame);
                }
            }
            Some(ReacquireAction::SearchFullFrame) => self.try_reacquire_full_frame(frame),
            Some(ReacquireAction::SearchLocal) | None => {}
        }

        pulses
    }

    fn try_reacquire_full_frame(&mut self, frame: &GuideFrame) {
        let opts = self.settings.star_finder.clone();
        let max = if self.settings.multi_star.multi_star_enabled {
            self.settings.multi_star.max_list_size
        } else {
            1
        };
        let found = GuideStar::auto_find(
            frame,
            0,
            self.tracker.search_region(),
            IntRect::EMPTY,
            max,
            &opts,
            None,
        );

        // only accept a candidate near where the star was last seen: a different star elsewhere
        // in the frame would make the guider drive the mount towards the old lock position
        let anchor = if self.last_star_position.is_valid {
            self.last_star_position
        } else {
            self.lock_position
        };
        let max_distance = 3.0 * f64::from(self.tracker.search_region());
        let mut best: Option<(usize, f64)> = None;
        for (i, s) in found.iter().enumerate() {
            if !self.reacquire.is_plausible(s.mass, s.snr) {
                continue;
            }

            let d = if anchor.is_valid {
                s.position.distance_to(anchor)
            } else {
                0.0
            };
            if anchor.is_valid && d > max_distance {
                continue;
            }

            // OrderBy is stable: the first of equal distances wins
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }

        let Some((i, _)) = best else {
            return;
        };
        self.tracker
            .initialize_from_search(frame, &found[i], &found);
    }

    fn invert_dec_after_flip(&mut self, now: Time) {
        let (Some(cal), Some(adj)) = (self.calibration.clone(), self.adjustment.clone()) else {
            return;
        };

        let inverted = adjuster::invert_dec(&cal);
        self.settings.dec_flip_required = !self.settings.dec_flip_required;
        self.base_settings.dec_flip_required = self.settings.dec_flip_required;
        self.use_calibration(CalibrationAdjustment {
            calibration: inverted.clone(),
            ..adj
        });
        self.dec_flip.reset();
        self.flip_inverted = true;
        self.corrector.dec_algorithm.reset();
        self.reset_dec_direction("Dec reversed after the meridian flip");
        self.alert(GuideErrorCode::DecFlipCorrected, None);
        self.emit(GuiderEvent::CalibrationUpdated {
            t: now,
            calibration: inverted,
            dec_flip_required: self.settings.dec_flip_required,
        });
    }

    fn update_settle(&mut self, now: Time, ra_only: bool) {
        if !self.settle.is_active() {
            return;
        }

        let error = self
            .tracker
            .distances
            .current_error(ra_only, now.as_millisecond());
        let Some(p) = self.settle.update(self.tracker.is_locked(), error, now) else {
            return;
        };
        match p.outcome {
            SettleOutcome::InProgress => self.emit(GuiderEvent::Settling {
                t: now,
                distance: p.distance,
                time: p.time_in_range_sec,
                settle_time: p.settle_time_sec,
                star_locked: p.star_locked,
            }),
            SettleOutcome::Succeeded => {
                self.finish_settle(now, SettleResult::settled(p.total_frames, p.dropped_frames));
            }
            SettleOutcome::TimedOut => {
                self.alert(GuideErrorCode::SettleTimeout, None);
                self.finish_settle(
                    now,
                    SettleResult {
                        success: false,
                        error: Some("timed-out waiting for guider to settle".to_owned()),
                        total_frames: p.total_frames,
                        dropped_frames: p.dropped_frames,
                        code: GuideErrorCode::SettleTimeout,
                    },
                );
            }
        }
    }

    fn begin_settle(&mut self, p: SettleParams) {
        let now = self.now();
        self.settle.begin(p, now);
        self.emit(GuiderEvent::SettleBegin { t: now });
    }

    // the Dec mode the corrector uses for the settings' mode: both directions while a dither's
    // settle allows them
    fn dec_mode_in_use(&self, configured: DecGuideMode) -> DecGuideMode {
        if self.dec_both_ways_for_settle
            && matches!(configured, DecGuideMode::North | DecGuideMode::South)
        {
            DecGuideMode::Auto
        } else {
            configured
        }
    }

    // PHD2 PhdController: temporarily allow both Dec directions while settling after a dither
    fn begin_dec_both_ways(&mut self) {
        if matches!(
            self.settings.dec_guide_mode,
            DecGuideMode::North | DecGuideMode::South
        ) {
            self.dec_both_ways_for_settle = true;
            self.corrector.set_dec_guide_mode(DecGuideMode::Auto);
        }
    }

    // the dither's settle is over (finished, cut short, or guiding stopped): back to the
    // configured Dec mode
    fn end_dec_both_ways(&mut self) {
        if !self.dec_both_ways_for_settle {
            return;
        }

        self.dec_both_ways_for_settle = false;
        self.corrector
            .set_dec_guide_mode(self.settings.dec_guide_mode);
    }

    fn finish_settle(&mut self, now: Time, result: SettleResult) {
        self.end_dec_both_ways();
        self.corrector.guiding_dither_settle_done(result.success);
        self.emit(GuiderEvent::SettleDone {
            t: now,
            status: i32::from(!result.success),
            error: result.error.clone(),
            total_frames: result.total_frames,
            dropped_frames: result.dropped_frames,
        });
        self.complete_pending(result);
    }

    fn dither_core(&mut self, amount_px: f64, ra_only: bool, op: PendingOperation) {
        let t = match self.transform {
            Some(t)
                if matches!(
                    self.state,
                    GuiderState::Guiding | GuiderState::LostLock | GuiderState::Reacquiring
                ) =>
            {
                t
            }
            _ => {
                self.complete_op(
                    &op.cell,
                    SettleResult::failed(
                        GuideErrorCode::DitherFailed,
                        Some("cannot dither if not guiding".to_owned()),
                    ),
                );
                return;
            }
        };

        if self.is_coach_measuring() {
            self.complete_op(
                &op.cell,
                SettleResult::failed(
                    GuideErrorCode::DitherFailed,
                    Some("cannot dither during a Guiding Coach measurement".to_owned()),
                ),
            );
            return;
        }

        let now = self.now();
        let dec_off = self.corrector.dec_guide_mode() == DecGuideMode::Off;
        let mount_delta = self
            .dither_planner
            .next_mount_offset(amount_px, ra_only || dec_off);
        let tracker = &self.tracker;
        let plan = DitherPlanner::plan(
            self.lock_position,
            mount_delta,
            self.frame_width,
            self.frame_height,
            |m| t.mount_to_camera(m),
            |p| tracker.is_valid_lock_position(p),
        );
        if !plan.lock_position_valid {
            self.complete_op(
                &op.cell,
                SettleResult::failed(
                    GuideErrorCode::DitherFailed,
                    Some("move lock failed".to_owned()),
                ),
            );
            return;
        }

        let settle = op.settle;
        self.replace_pending(op);
        self.set_lock_position_core(plan.new_lock_position);
        self.corrector
            .guiding_dithered(plan.mount_delta.x, plan.mount_delta.y, now);

        // the lock moved by the mount delta: the offsets the dither creates are its negative
        self.pulse_model
            .dither_started(-plan.mount_delta.x, -plan.mount_delta.y);

        // the open-loop Dec position continues in a new segment after the recovery
        self.dec_direction.dec_drift.break_segment();
        self.tracker
            .add_dither_distance(plan.camera_delta.distance(), plan.mount_delta.x.abs());
        if self.settings.fast_recenter {
            self.recenter
                .start(plan.mount_delta, f64::from(self.tracker.search_region()));
        }

        self.emit(GuiderEvent::GuidingDithered {
            t: now,
            dx: plan.mount_delta.x,
            dy: plan.mount_delta.y,
        });

        self.begin_dec_both_ways();
        self.runaway.reset();
        self.response.reset();
        self.begin_settle(settle);
    }

    fn stop_guiding_core(&mut self, next: GuiderState) {
        if self.state.is_guiding_active() || self.state == GuiderState::Calibrating {
            self.corrector.guiding_stopped();
            self.pulse_model.interrupt(true);
            self.calibration_process = None;
            self.cancel_play_probe();
            self.settle.cancel();
            self.end_dec_both_ways();
            self.recenter.cancel();
            let now = self.now();
            self.emit(GuiderEvent::GuidingStopped { t: now });
            self.complete_pending(SettleResult::failed(
                GuideErrorCode::None,
                Some("guiding stopped".to_owned()),
            ));
            self.set_state(if self.tracker.is_locked() {
                next
            } else {
                GuiderState::Looping
            });
        }

        self.clear_requests();
        self.full_pause = false;
        self.user_paused = false;
    }

    fn resume_core(&mut self) {
        let snapshot = self.safe_snapshot();
        if self.restart_if_rotator_turned(&snapshot, true) {
            return;
        }

        let now = self.now();
        self.full_pause = false;
        if let (Some(cal), Some(_)) = (self.calibration.clone(), &self.adjustment) {
            // the mount may have flipped while paused
            let snapshot = self.safe_snapshot();
            let adj = self.adjust_calibration(&cal, &snapshot);
            if adj.is_valid {
                self.alert_rotator_turn(&adj);
                let flipped = adj.flipped;
                self.use_calibration(adj);
                if flipped
                    && self.settings.verify_dec_after_flip
                    && self.settings.dec_guide_mode != DecGuideMode::Off
                {
                    self.dec_flip.start();
                    self.flip_time = Some(now);
                    self.flip_inverted = false;
                }

                if flipped {
                    self.reset_dec_direction("meridian flip");
                }
            }
        }

        // the mount may have moved while paused: the open-loop Dec position continues in a new
        // segment
        self.dec_direction.dec_drift.break_segment();
        self.corrector.guiding_resumed();
        self.tracker.distances.need_reset = true;
        self.runaway.reset();
        self.response.reset();
        self.set_state(GuiderState::Guiding);
        self.emit(GuiderEvent::Resumed { t: now });
    }

    fn handle_mount_state(&mut self, snapshot: &MountSnapshot) {
        let reason = self.mount_watch.update(snapshot);
        self.on_coach_mount_snapshot(snapshot);

        if !(self.state.is_guiding_active() || self.state == GuiderState::Calibrating) {
            return;
        }

        if reason != MountPauseReason::None {
            if self.state == GuiderState::Calibrating {
                let now = self.now();
                self.fail_calibration(
                    pause_code(reason),
                    Some(format!("mount {}", pause_reason_name(reason))),
                    now,
                );
                return;
            }

            if !self.auto_paused {
                self.auto_paused = true;
                self.corrector.guiding_paused();
                self.alert(pause_code(reason), None);
                if self.state != GuiderState::Paused {
                    self.set_state(GuiderState::Paused);
                }

                let now = self.now();
                self.emit(GuiderEvent::Paused {
                    t: now,
                    reason: pause_reason_name(reason).to_owned(),
                });
            }

            return;
        }

        if self.auto_paused {
            if self.mount_watch.requires_explicit_resume() {
                // stay paused until the host calls resume()/start_guiding
                self.needs_restart_after_move = true;
                return;
            }

            self.auto_paused = false;
            if self.user_paused {
                // the user paused before/while the mount moved: stay paused until they resume
                return;
            }

            self.resume_core();
            return;
        }

        // a paused run (by the user) waits for resume, which checks the rotator
        if self.state != GuiderState::Paused {
            self.restart_if_rotator_turned(snapshot, false);
        }
    }

    fn pulse_rejected(&mut self, reason: &str) {
        self.pulses_rejected_since_alert += 1;
        let now = self.now();
        if let Some(last) = self.last_pulse_rejected_alert
            && ticks_between(now, last) < duration_ticks(Duration::from_mins(5))
        {
            return;
        }

        self.last_pulse_rejected_alert = Some(now);
        self.alert(
            GuideErrorCode::PulseRejected,
            Some(format!(
                "{reason} ({} rejected since the last alert)",
                self.pulses_rejected_since_alert
            )),
        );
        self.pulses_rejected_since_alert = 0;
    }

    // --------------------------------------------------------------------------------- helpers

    /// Re-applying unchanged settings keeps every state: only the constructor's initial call
    /// builds the algorithms, statistics and monitors unconditionally.
    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# ApplySettings")]
    fn apply_settings(&mut self, s: &GuiderSettings, initial: bool) {
        let old = std::mem::replace(&mut self.settings, s.clone());
        let camera_pixel_size = self.camera.pixel_size_um();
        self.pixel_scale = s.pixel_scale(camera_pixel_size);

        let mut finder = s.star_finder.clone();
        finder.pixel_scale = self.pixel_scale;
        self.tracker.finder_options = finder;
        self.tracker.set_options(s.multi_star.clone());

        self.preprocessor.noise_reduction = s.noise_reduction;
        self.configure_incidents();

        let min_move = s
            .min_move_px
            .unwrap_or_else(|| min_move::smart_default(self.pixel_scale));
        let same_min_move = old.min_move_px == s.min_move_px
            && min_move::smart_default(old.pixel_scale(camera_pixel_size)).to_bits()
                == min_move::smart_default(self.pixel_scale).to_bits();
        let same_pixels = old.binning == s.binning;
        let mut ra = if initial {
            Some(self.create_algorithm(&s.ra_algorithm, GuideAxis::Ra, min_move))
        } else {
            self.next_algorithm(
                GuideAxis::Ra,
                &old.ra_algorithm,
                &s.ra_algorithm,
                min_move,
                same_min_move,
                same_pixels,
            )
        };
        self.restore_configured_periodic_error(
            ra.as_deref_mut(),
            &old.ra_algorithm,
            &s.ra_algorithm,
        );
        let dec = if initial {
            Some(self.create_algorithm(&s.dec_algorithm, GuideAxis::Dec, min_move))
        } else {
            self.next_algorithm(
                GuideAxis::Dec,
                &old.dec_algorithm,
                &s.dec_algorithm,
                min_move,
                same_min_move,
                same_pixels,
            )
        };

        // The corrector, its limiter and the fixed backlash compensation stay for the guider's
        // lifetime and take the new values.
        let limiter = self.corrector.limiter.clone();
        {
            let mut l = limiter.lock();
            l.set_max_ra_duration(s.max_ra_duration_ms);
            l.set_max_dec_duration(s.max_dec_duration_ms);
        }
        self.create_backlash(s);
        if let Some(fixed) = self.fixed_backlash()
            && fixed.0
            && fixed.1 > limiter.lock().max_dec_duration_ms()
        {
            // the compensation raises the Dec maximum to its pulse; the maximum was just set
            // back from the settings
            limiter.lock().set_max_dec_duration(fixed.1);
        }

        if let Some(ra) = ra {
            self.corrector.ra_algorithm = ra;
        }
        if let Some(dec) = dec {
            self.corrector.dec_algorithm = dec;
        }
        // a new algorithm while the output is off (a coach measurement): GuidingDisabled is a
        // no-op for every PHD2 port

        self.corrector.set_min_pulse_ms(s.min_pulse_ms);
        if !matches!(s.dec_guide_mode, DecGuideMode::North | DecGuideMode::South) {
            // Off, Auto or Drift chosen during a dither's settle applies at once
            self.dec_both_ways_for_settle = false;
        }

        // resets the backlash state only when the effective mode really changes (PHD2
        // Scope::SetDecGuideMode)
        let mode = self.dec_mode_in_use(s.dec_guide_mode);
        self.corrector.set_dec_guide_mode(mode);
        if !initial {
            self.dec_guide_mode_changed(old.dec_guide_mode, s.dec_guide_mode);
            if !same_pixels {
                // the drift is measured in pixels
                self.reset_dec_direction("binning changed");
            }
        }

        self.dither_planner.mode = s.dither_mode;
        self.dither_planner.scale_factor = s.dither_scale;

        if old.stats_window != s.stats_window || initial {
            self.stats =
                GuidingStatistics::new(s.stats_window, self.pixel_scale).unwrap_or_else(|_| {
                    let mut st = GuidingStatistics::default();
                    st.pixel_scale = self.pixel_scale;
                    st
                });
        } else {
            self.stats.pixel_scale = self.pixel_scale;
        }

        // records compare by value: only a real change of the safety settings rebuilds the
        // monitors (and loses their state)
        if old.safety != s.safety || initial {
            self.runaway = RunawayDetector::new(&s.safety);
            self.response = MountResponseMonitor::new(&s.safety);
            self.mount_watch = MountStateWatcher::new(&s.safety);
            self.camera_retry = CameraRetryPolicy::new(&s.safety);
            self.reacquire = ReacquirePolicy::new(&s.safety);
            self.slow_processing = SlowProcessingMonitor::new(&s.safety);
        }

        if !initial {
            let now = self.now();
            self.emit(GuiderEvent::SettingsChanged { t: now });
            if s.pulse_model && !old.pulse_model && self.state.is_guiding_active() {
                self.emit_pulse_model_in_use(now);
            }
        }
    }

    /// Per axis: an algorithm whose settings did not change keeps running with its state;
    /// another kind starts over. `None` keeps the algorithm in use (C# returns `current`).
    fn next_algorithm(
        &mut self,
        axis: GuideAxis,
        was: &AlgorithmSettings,
        next: &AlgorithmSettings,
        min_move: f64,
        same_min_move: bool,
        same_pixels: bool,
    ) -> Option<Box<dyn GuideAlgorithm>> {
        let fresh = self.create_algorithm(next, axis, min_move);
        let current = match axis {
            GuideAxis::Ra => self.corrector.ra_algorithm.as_mut(),
            GuideAxis::Dec => self.corrector.dec_algorithm.as_mut(),
        };
        if current.name() != fresh.name() {
            return Some(fresh);
        }
        let predictive = as_predictive_mut(current);
        if predictive.is_some() && !same_pixels {
            return Some(fresh);
        }

        // the smart min move is for the PHD2 algorithms only
        if same_algorithm(was, next) && (same_min_move || predictive.is_some()) {
            return None;
        }
        if let Some(predictive) = predictive {
            predictive.change_parameters(next.parameters.as_ref());
            return None;
        }

        Some(fresh)
    }

    /// Build the requested algorithm and apply its parameters. Unsupported kinds emit a fault
    /// and fall back to the axis default.
    fn create_algorithm(
        &mut self,
        a: &AlgorithmSettings,
        axis: GuideAxis,
        min_move: f64,
    ) -> Box<dyn GuideAlgorithm> {
        let mut alg = match factory::create_with_min_move(a.kind, axis, min_move) {
            Ok(alg) => alg,
            Err(UnsupportedAlgorithm(kind)) => {
                let fallback = match axis {
                    GuideAxis::Ra => factory::DEFAULT_RA_ALGORITHM,
                    GuideAxis::Dec => factory::DEFAULT_DEC_ALGORITHM,
                };
                self.report_fault(
                    "Guider.Algorithm",
                    "NotSupportedException",
                    &format!(
                        "Guide algorithm {} is not available; using {}",
                        kind.name(),
                        fallback.name()
                    ),
                );
                match factory::create_with_min_move(fallback, axis, min_move) {
                    Ok(alg) => alg,
                    // the PHD2 defaults are always available
                    Err(_) => Box::new(crate::algorithms::identity::IdentityAlgorithm::new()),
                }
            }
        };
        if let Some(params) = &a.parameters {
            for (name, value) in params {
                alg.try_set_param(name, *value);
            }
        }

        alg
    }

    fn optics(&self) -> GuideOptics {
        GuideOptics {
            focal_length_mm: self.settings.focal_length_mm,
            pixel_size_um: if self.settings.pixel_size_um > 0.0 {
                self.settings.pixel_size_um
            } else {
                self.camera.pixel_size_um()
            },
            binning: self.settings.binning,
        }
    }

    fn calibration_distance_px(&self, snapshot: &MountSnapshot) -> i32 {
        if self.settings.auto_calibration_step {
            step_calculator::recommend(
                &self.optics(),
                Some(snapshot),
                step_calculator::DEFAULT_STEPS,
                None,
            )
            .distance_px
        } else {
            self.settings.calibration.distance_px
        }
    }

    #[allow(clippy::float_cmp, reason = "C# compares the coordinates exactly")]
    fn set_lock_position_core(&mut self, p: GuidePoint) {
        if !self.lock_position.is_valid
            || self.lock_position.x != p.x
            || self.lock_position.y != p.y
        {
            self.lock_position = p;
            let now = self.now();
            self.emit(GuiderEvent::LockPositionSet {
                t: now,
                x: p.x,
                y: p.y,
            });
        }
    }

    fn set_state(&mut self, s: GuiderState) {
        let prev = self.state;
        if prev == s {
            return;
        }

        self.state = s;
        let now = self.now();
        self.emit(GuiderEvent::AppState {
            t: now,
            state: s,
            previous: prev,
        });
    }

    fn alert(&mut self, code: GuideErrorCode, detail: Option<String>) {
        let info = GuideErrorCatalog::get(code);
        let incident_id = self.incident_for_alert_with_detail(code, detail.as_deref());
        let now = self.now();
        let e = super::events::AlertEvent {
            t: now,
            code,
            severity: info.severity,
            message: info.title.clone(),
            detail,
            incident_id,
        };
        if info.severity != GuideErrorSeverity::Info {
            self.last_error = Some(info);
        }

        self.emit(GuiderEvent::Alert(e));
    }

    fn fail(&mut self, code: GuideErrorCode, detail: Option<String>) {
        self.on_guider_failed_for_coach(code);
        self.alert(code, detail.clone());
        if self.state.is_guiding_active() || self.state == GuiderState::Calibrating {
            self.corrector.guiding_stopped();
            let now = self.now();
            self.emit(GuiderEvent::GuidingStopped { t: now });
        }

        self.settle.cancel();
        self.end_dec_both_ways();
        self.recenter.cancel();
        self.calibration_process = None;
        self.cancel_play_probe();
        self.clear_requests();
        self.full_pause = false;
        self.user_paused = false;
        self.set_state(GuiderState::Failed);
        self.complete_pending(SettleResult::failed(code, detail));
    }

    // a newer start or dither carries on what the pending one began: the replaced caller gets
    // the newer one's outcome instead of a failure while guiding goes on
    fn replace_pending(&mut self, op: PendingOperation) {
        let newer = op.cell.clone();
        if let Some(replaced) = self.pending.replace(op) {
            replaced.cell.follow(newer);
        }
    }

    fn complete_pending(&mut self, result: SettleResult) {
        if let Some(p) = self.pending.take() {
            self.complete_op(&p.cell, result);
        }
    }

    #[allow(
        clippy::unused_self,
        reason = "kept as the C# method for the call sites"
    )]
    fn complete_op(&mut self, cell: &Arc<OpCell>, result: SettleResult) {
        cell.complete(result);
    }

    fn emit(&mut self, e: GuiderEvent) {
        self.observe_incident_event(&e);
        if self.defer_events {
            self.deferred_events.push(Outgoing::Event(e));
            return;
        }

        self.out.push(Outgoing::Event(e));
    }

    fn flush_events(&mut self) {
        let deferred = std::mem::take(&mut self.deferred_events);
        self.out.extend(deferred);
    }
}

fn same_algorithm(a: &AlgorithmSettings, b: &AlgorithmSettings) -> bool {
    if a.kind != b.kind {
        return false;
    }

    let empty = BTreeMap::new();
    let pa = a.parameters.as_ref().unwrap_or(&empty);
    let pb = b.parameters.as_ref().unwrap_or(&empty);
    #[allow(clippy::float_cmp, reason = "C# compares the values exactly")]
    let same = pa.len() == pb.len() && pa.iter().all(|(k, v)| pb.get(k).is_some_and(|w| w == v));
    same
}

fn signed_ms(duration: i32, dir: GuideDirection) -> i32 {
    if matches!(dir, GuideDirection::West | GuideDirection::South) {
        -duration
    } else {
        duration
    }
}

fn pause_code(r: MountPauseReason) -> GuideErrorCode {
    match r {
        MountPauseReason::Slewing | MountPauseReason::Homing => GuideErrorCode::MountSlewing,
        MountPauseReason::Parked => GuideErrorCode::MountParked,
        MountPauseReason::TrackingOff => GuideErrorCode::MountTrackingOff,
        MountPauseReason::Disconnected | MountPauseReason::None => {
            GuideErrorCode::MountDisconnected
        }
    }
}

/// C# `MountPauseReason.ToString()`.
fn pause_reason_name(r: MountPauseReason) -> &'static str {
    match r {
        MountPauseReason::None => "None",
        MountPauseReason::Slewing => "Slewing",
        MountPauseReason::Parked => "Parked",
        MountPauseReason::Homing => "Homing",
        MountPauseReason::TrackingOff => "TrackingOff",
        MountPauseReason::Disconnected => "Disconnected",
    }
}

fn to_star_infos(r: &MultiStarFrameResult) -> Vec<StarInfo> {
    r.stars
        .iter()
        .map(|s| {
            let used = matches!(
                s.status,
                TrackedStarStatus::Primary
                    | TrackedStarStatus::Used
                    | TrackedStarStatus::FallbackUsed
            );
            StarInfo {
                x: s.star.position.x,
                y: s.star.position.y,
                snr: s.star.snr,
                mass: s.star.mass,
                hfd: s.star.hfd,
                is_primary: s.index == 0,
                used,
                weight: s.weight,
                reject_reason: if used {
                    None
                } else {
                    Some(s.status.name().to_owned())
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_result_failed_uses_catalogue_title() {
        let r = SettleResult::failed(GuideErrorCode::DitherFailed, None);
        assert!(!r.success);
        assert_eq!(r.error.as_deref(), Some("Dither failed"));
        let r = SettleResult::failed(GuideErrorCode::None, Some("x".into()));
        assert_eq!(r.error.as_deref(), Some("x"));
        assert!(SettleResult::cancelled().is_cancelled());
        assert!(!r.is_cancelled());
    }

    #[tokio::test]
    async fn a_replaced_operation_completes_with_the_newer_outcome() {
        let a = OpCell::new(CancellationToken::new());
        let b = OpCell::new(CancellationToken::new());
        a.follow(b.clone());
        b.complete(SettleResult::settled(3, 0));
        assert_eq!(a.wait().await, SettleResult::settled(3, 0));

        let ct = CancellationToken::new();
        let c = OpCell::new(CancellationToken::new());
        let d = OpCell::new(ct.clone());
        c.follow(d);
        ct.cancel();
        assert_eq!(c.wait().await, replaced_cancelled());
    }
}

#[cfg(test)]
mod lost_star_tests {
    use super::{GuiderSettings, LostStar};
    use crate::core::clock::Time;

    /// Seconds until the star counts as lost, with a frame every `cadence` seconds.
    fn gives_up_after(exposure_ms: f64, cadence: i64) -> i64 {
        let mut settings = GuiderSettings {
            exposure_ms,
            ..GuiderSettings::default()
        };
        settings.safety.reacquire_timeout_sec = 60.0;
        let mut lost = LostStar::default();
        (0..10_000)
            .map(|frame| frame * cadence)
            .find(|&at| lost.too_long(&settings, Time::from_second(at).unwrap()))
            .unwrap()
    }

    #[test]
    fn a_slow_camera_does_not_stretch_the_lost_star_timeout() {
        assert_eq!(gives_up_after(1000.0, 1), 60);
        assert_eq!(gives_up_after(500.0, 6), 66);
        // a few frames are always tried
        assert_eq!(gives_up_after(500.0, 40), 160);
    }
}
