// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.Coach.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Safety.cs (CoachMountGate)

//! Guiding Coach integration of the guider (C# `Guider.Coach.cs`): the temporary settings
//! overlay, the measurement and observer frame hooks, session interrupts, the camera lease for
//! measurements outside the loop, events published from other threads and the live hints. Also
//! `CombinedPositionMeter` of the same file and `CoachMountGate` of `Safety.cs`.
//!
//! Threading: the C# partial relies on `Volatile`/`Interlocked` fields. Here all state sits in
//! [`CoachSeam`] inside the guider state (one mutex). Two parts are shared without that lock,
//! because the coach's progress callbacks run inside a guide frame (the state locked): the queue
//! of published events and a mirror of the host settings ([`CoachLink`]).
//!
//! Loop-side entry points that need the frame data (`on_coach_measurement_frame`,
//! `on_coach_observe_frame`, `on_coach_star_lost_frame`, `on_live_hint_step`,
//! `on_coach_mount_snapshot`) are called by the guide loop in `mod.rs`.

use std::any::Any;
use std::collections::VecDeque;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{
    Guider, GuiderInner, MOUNT_NAME, Outgoing, SettleResult, SharedState, lock, panic_message,
    seconds_between, to_star_infos,
};
use crate::algorithms::axis_corrector::GuideCorrection;
use crate::calibration::mount_transform::MountTransform;
use crate::coach::hooks::{CoachFrame, CoachFrameHook};
use crate::coach::live_hint_analyser::{LiveHintAnalyser, LiveHintInput};
use crate::coach::models::{CoachFinding, coach_interrupt_reasons};
use crate::core::clock::{Clock, Time};
use crate::core::directions::GuideAxis;
use crate::core::guide_frame::GuideFrame;
use crate::core::guide_point::GuidePoint;
use crate::core::hardware::{CameraSource, MountSnapshot, MountState, PulseOutput};
use crate::core::pulse_command::PulseCommand;
use crate::guiding::events::{GuideStepEvent, GuiderEvent};
use crate::guiding::guide_errors::GuideErrorCode;
use crate::guiding::safety::{MountPauseReason, MountStateWatcher, SafetySettings};
use crate::guiding::settings::GuiderSettings;
use crate::guiding::settle_monitor::SettleParams;
use crate::guiding::state::GuiderState;
use crate::multi_star::measurement_uncertainty::MeasurementUncertainty;
use crate::multi_star::types::{MultiStarFrameResult, TrackerOutcome};
use crate::stars::star::{GuideStar, Star};
use crate::stars::star_finder_options::StarFinderOptions;

/// Why a coach session is interrupted (C# `CoachInterruptReasons`; the strings are
/// [`coach_interrupt_reasons`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoachInterruptReason {
    /// A guiding command of the host.
    Guiding,
    /// A dither.
    Dither,
    /// Capture stopped.
    Stopped,
    /// A goto, park or a slewing report that persisted.
    Slew,
    /// Tracking stayed off.
    TrackingOff,
    /// A device disconnected.
    Disconnect,
    /// The session failed inside the guide loop.
    Error,
}

impl CoachInterruptReason {
    /// The C# `CoachInterruptReasons` string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Guiding => coach_interrupt_reasons::GUIDING,
            Self::Dither => coach_interrupt_reasons::DITHER,
            Self::Stopped => coach_interrupt_reasons::STOPPED,
            Self::Slew => coach_interrupt_reasons::SLEW,
            Self::TrackingOff => coach_interrupt_reasons::TRACKING_OFF,
            Self::Disconnect => coach_interrupt_reasons::DISCONNECT,
            Self::Error => coach_interrupt_reasons::ERROR,
        }
    }
}

/// Called once when a host command or the guide loop interrupts the attached session (C#
/// `Action<string>`).
pub(crate) type CoachInterruptFn = Arc<dyn Fn(CoachInterruptReason) + Send + Sync>;

/// The coach's temporary settings overlay (C# `Func<GuiderSettings, GuiderSettings>`).
pub(crate) type CoachOverlay = Arc<dyn Fn(&GuiderSettings) -> GuiderSettings + Send + Sync>;

/// A frame hook installed by a coach step, with a handle to the step's object (tests look at it,
/// C# `Guider.CoachHook is TrialObserver`).
pub(crate) struct InstalledHook {
    hook: Box<dyn CoachFrameHook>,
    handle: Arc<dyn Any + Send + Sync>,
}

impl InstalledHook {
    /// Installs the shared step object `h` as the hook.
    pub(crate) fn new<H>(h: Arc<H>) -> Self
    where
        H: Any + Send + Sync,
        Arc<H>: CoachFrameHook + 'static,
    {
        Self {
            hook: Box::new(h.clone()),
            handle: h,
        }
    }
}

impl std::fmt::Debug for InstalledHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstalledHook")
            .field("suspends_guiding", &self.hook.suspends_guiding())
            .finish_non_exhaustive()
    }
}

/// The parts of the coach state used without the guider state locked: the published-event queue
/// (C# `ConcurrentQueue`) and a mirror of the host settings (`BaseSettings`, kept current by
/// `compose_settings`), both read from progress callbacks that run inside a guide frame.
#[derive(Clone)]
pub(crate) struct CoachLink {
    shared: Arc<SharedState>,
    published: Arc<Mutex<VecDeque<GuiderEvent>>>,
    base: Arc<Mutex<GuiderSettings>>,
}

impl std::fmt::Debug for CoachLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoachLink").finish_non_exhaustive()
    }
}

impl CoachLink {
    /// C# `Guider.PublishEvent`: delivered by the loop (deferred behind pulses), or directly when
    /// it is not running.
    pub(crate) fn publish_event(&self, e: GuiderEvent) {
        lock(&self.published).push_back(e);
        if !self.shared.is_loop_running() {
            let items: Vec<Outgoing> = lock(&self.published)
                .drain(..)
                .map(Outgoing::Event)
                .collect();
            self.shared.publish(items);
        }
    }

    /// The host settings without the coach's overlay (C# `BaseSettings`); safe inside a frame.
    pub(crate) fn base_settings(&self) -> GuiderSettings {
        lock(&self.base).clone()
    }

    /// The guide camera.
    pub(crate) fn camera(&self) -> Arc<dyn CameraSource> {
        self.shared.camera.clone()
    }

    /// The clock.
    pub(crate) fn clock(&self) -> Arc<dyn Clock> {
        self.shared.clock.clone()
    }
}

/// The coach state of the guider (fields of `Guider.Coach.cs`).
#[allow(
    clippy::struct_excessive_bools,
    reason = "1:1 port of the C# Guider.Coach fields"
)]
pub(crate) struct CoachSeam {
    // events published from outside the loop, delivered by it
    published: Arc<Mutex<VecDeque<GuiderEvent>>>,
    base_mirror: Arc<Mutex<GuiderSettings>>,
    live_hints: Arc<LiveHintAnalyser>,
    combined_meter: CombinedPositionMeter,
    mount_gate: CoachMountGate,
    mount_busy: bool,
    pulses_dropped: bool,
    interrupt: Option<CoachInterruptFn>,
    hook: Option<InstalledHook>,
    overlay: Option<CoachOverlay>,
    stopping_capture: bool,
    camera_leased: bool,
    deferred_loop_start: bool,
    deferred_loop_token: Option<CancellationToken>,
}

impl Default for CoachSeam {
    fn default() -> Self {
        Self {
            published: Arc::new(Mutex::new(VecDeque::new())),
            base_mirror: Arc::new(Mutex::new(GuiderSettings::default())),
            live_hints: Arc::new(LiveHintAnalyser::new()),
            combined_meter: CombinedPositionMeter::default(),
            mount_gate: CoachMountGate::default(),
            mount_busy: false,
            pulses_dropped: false,
            interrupt: None,
            hook: None,
            overlay: None,
            stopping_capture: false,
            camera_leased: false,
            deferred_loop_start: false,
            deferred_loop_token: None,
        }
    }
}

impl std::fmt::Debug for CoachSeam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoachSeam")
            .field("hook", &self.hook)
            .field("attached", &self.interrupt.is_some())
            .field("overlay", &self.overlay.is_some())
            .finish_non_exhaustive()
    }
}

impl CoachSeam {
    /// True while a frame hook is installed.
    pub(crate) fn has_hook(&self) -> bool {
        self.hook.is_some()
    }

    fn is_measuring(&self) -> bool {
        self.hook
            .as_ref()
            .is_some_and(|h| h.hook.suspends_guiding())
    }
}

// ------------------------------------------------------------------------- public / coach API

impl Guider {
    /// Active live coaching hints (not expired, not dismissed) of the current guiding session.
    /// One-time hints only while guiding and while the current settings still call for them (C#
    /// `ActiveHints`).
    #[must_use]
    pub fn active_hints(&self) -> Vec<CoachFinding> {
        self.read(|g| {
            g.coach.live_hints.get_active(
                g.clock.utc_now(),
                Some(g.settings.exposure_ms / 1000.0),
                matches!(
                    g.state,
                    GuiderState::Guiding
                        | GuiderState::Paused
                        | GuiderState::LostLock
                        | GuiderState::Reacquiring
                ),
            )
        })
    }

    /// Hides a live hint for the rest of the guiding session. False for an unknown id.
    #[must_use]
    pub fn dismiss_hint(&self, id: &str) -> bool {
        self.live_hints().dismiss(id)
    }

    /// True while a Guiding Coach session is attached (guiding commands interrupt it).
    #[must_use]
    pub fn is_coach_attached(&self) -> bool {
        self.read(|g| g.coach.interrupt.is_some())
    }

    /// The live hint analyser (e.g. to hand it the seeing floor measured by the coach).
    #[must_use]
    pub fn live_hints(&self) -> Arc<LiveHintAnalyser> {
        self.read(|g| g.coach.live_hints.clone())
    }

    /// Settings as set by the host, without the coach's temporary overlay (C# `BaseSettings`).
    #[must_use]
    pub fn base_settings(&self) -> GuiderSettings {
        self.read(|g| g.base_settings.clone())
    }

    /// True while the coach's temporary settings overlay is set (C# internal `HasCoachOverlay`;
    /// tests).
    #[doc(hidden)]
    #[must_use]
    pub fn has_coach_overlay(&self) -> bool {
        self.read(|g| g.coach.overlay.is_some())
    }

    /// True while a coach frame hook is installed (C# internal `HasCoachHook`; tests).
    #[doc(hidden)]
    #[must_use]
    pub fn has_coach_hook(&self) -> bool {
        self.read(|g| g.coach.hook.is_some())
    }

    /// Guiding output state of the corrector, false only during coach measurements (C# internal
    /// `GuidingOutputEnabled`; tests).
    #[doc(hidden)]
    #[must_use]
    pub fn guiding_output_enabled(&self) -> bool {
        self.read(|g| g.corrector.guiding_enabled())
    }

    /// The installed frame hook's step object when it is a `T` (C# internal `CoachHook is T`;
    /// tests).
    #[doc(hidden)]
    #[must_use]
    pub fn coach_hook_as<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        let handle = self.read(|g| g.coach.hook.as_ref().map(|h| h.handle.clone()))?;
        handle.downcast::<T>().ok()
    }

    /// Reserves the camera for captures outside the loop (the coach, the host's dark library).
    /// False while the loop runs; a loop start requested meanwhile waits for
    /// [`release_camera`](Self::release_camera).
    #[must_use]
    pub fn try_lease_camera(&self) -> bool {
        let shared = self.shared.clone();
        self.with_inner_now(move |g| {
            if g.coach.camera_leased || shared.is_loop_running() {
                return false;
            }

            g.coach.camera_leased = true;
            true
        })
    }

    /// Releases the camera; a loop start requested meanwhile happens now.
    pub fn release_camera(&self) {
        let (start, token) = self.with_inner_now(|g| {
            g.coach.camera_leased = false;
            let start = g.coach.deferred_loop_start;
            g.coach.deferred_loop_start = false;
            (start, g.coach.deferred_loop_token.take())
        });
        if start {
            self.shared.ensure_loop(token, true);
        }
    }

    // ---------------------------------------------------------- coach session API (crate)

    /// The parts of the coach state used without the state locked (published events, the host
    /// settings mirror); refreshes the mirror.
    pub(crate) fn coach_link(&self) -> CoachLink {
        let (published, base) = self.with_inner_now(|g| {
            *lock(&g.coach.base_mirror) = g.base_settings.clone();
            (g.coach.published.clone(), g.coach.base_mirror.clone())
        });
        CoachLink {
            shared: self.shared.clone(),
            published,
            base,
        }
    }

    /// Attaches a coach session; `on_interrupt` is called once when a host command or event
    /// interrupts it. False while another session is attached.
    pub(crate) fn attach_coach(&self, on_interrupt: CoachInterruptFn) -> bool {
        self.with_inner_now(|g| {
            if g.coach.interrupt.is_some() {
                return false;
            }

            g.coach.interrupt = Some(on_interrupt);
            g.coach.mount_gate.reset();
            true
        })
    }

    /// Debounced mount check for the coach outside the loop (camera check): busy while a
    /// condition is active, an interrupt reason once it is confirmed (see [`CoachMountGate`]).
    pub(crate) fn check_coach_mount(&self) -> CoachMountVerdict {
        self.with_inner_now(|g| {
            let snapshot = g.safe_snapshot();
            let now = g.clock.utc_now();
            let safety = g.settings.safety.clone();
            g.coach.mount_gate.update(&snapshot, now, &safety)
        })
    }

    /// Detaches the session (no further interrupts). Does not restore state; see
    /// [`clear_coach_state`](Self::clear_coach_state).
    pub(crate) fn detach_coach(&self) {
        self.with_inner_now(|g| g.coach.interrupt = None);
    }

    /// Installs (or removes with `None`) the frame hook; completes when the loop applied it.
    pub(crate) fn set_coach_hook(
        &self,
        hook: Option<InstalledHook>,
    ) -> impl Future<Output = ()> + Send + 'static + use<> {
        self.run_on_loop(move |g| g.set_coach_hook_core(hook))
    }

    /// Sets (or clears with `None`) the temporary settings overlay applied on top of the host
    /// settings; completes when the loop applied it.
    pub(crate) fn set_coach_overlay(
        &self,
        overlay: Option<CoachOverlay>,
    ) -> impl Future<Output = ()> + Send + 'static + use<> {
        self.run_on_loop(move |g| {
            g.coach.overlay = overlay;
            let composed = g.compose_settings();
            g.apply_settings(&composed, false);
        })
    }

    /// Removes hook and overlay: guiding output re-enabled, host settings restored.
    pub(crate) fn clear_coach_state(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        self.run_on_loop(GuiderInner::clear_coach_state_core)
    }

    /// Starts guiding for the coach without interrupting it; the loop is started even with
    /// auto-start off, with `loop_token`.
    pub(crate) fn start_guiding_for_coach(
        &self,
        settle: SettleParams,
        ct: CancellationToken,
        loop_token: Option<CancellationToken>,
    ) -> impl Future<Output = SettleResult> + Send + 'static + use<> {
        self.start_guiding_core(settle, false, ct, loop_token, true)
    }

    /// Stops guiding (keeps looping) without interrupting the session.
    pub(crate) fn stop_guiding_for_coach(&self) {
        self.post(|g| g.stop_guiding_core(GuiderState::Selected));
    }

    /// Starts looping (e.g. after the camera check stopped the loop) without interrupting the
    /// session.
    pub(crate) fn start_looping_for_coach(&self, loop_token: Option<CancellationToken>) {
        self.post(|g| {
            if matches!(g.state, GuiderState::Stopped | GuiderState::Failed) {
                g.clear_requests();
                g.set_state(GuiderState::Looping);
            }
        });
        self.shared.ensure_loop(loop_token, true);
    }

    /// Executes queued commands on the caller when the loop is not running (commands posted as
    /// it ended).
    pub(crate) fn flush_commands_if_idle(&self) {
        if !self.is_loop_running() {
            self.shared.drain_commands_now();
        }
    }

    /// Pauses guiding without interrupting the session.
    pub(crate) fn pause_for_coach(&self) {
        self.with_inner_now(|g| g.pause_core(false));
    }

    /// Stops the capture loop without interrupting the attached session (camera check).
    pub(crate) async fn stop_capture_for_coach(&self) {
        self.with_inner_now(|g| g.coach.stopping_capture = true);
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
        self.with_inner_now(|g| g.coach.stopping_capture = false);
    }

    /// The pulse output (C# internal `Output`).
    pub(crate) fn pulse_output(&self) -> Arc<dyn PulseOutput> {
        self.shared.output.clone()
    }

    /// The mount state source (C# internal `MountState`).
    pub(crate) fn mount_state(&self) -> Arc<dyn MountState> {
        self.read(|g| g.mount.clone())
    }

    /// Preprocesses a frame captured outside the loop like the loop does (the shared C#
    /// `Preprocessor`).
    pub(crate) fn preprocess_frame(&self, frame: GuideFrame) -> GuideFrame {
        self.with_inner_now(|g| g.preprocessor.process(frame))
    }

    /// True when the preprocessor has neither darks nor a defect map.
    pub(crate) fn has_no_dark_correction(&self) -> bool {
        self.read(|g| g.preprocessor.darks.is_none() && g.preprocessor.defect_map.is_none())
    }

    /// C# `RunOnLoopAsync`: runs `f` on the loop between frames, or right away when the loop is
    /// not running.
    fn run_on_loop<F>(&self, f: F) -> impl Future<Output = ()> + Send + 'static + use<F>
    where
        F: FnOnce(&mut GuiderInner) + Send + 'static,
    {
        let (tx, rx) = oneshot::channel::<()>();
        self.post(move |g| {
            f(g);
            let _ = tx.send(());
        });
        if !self.is_loop_running() {
            self.shared.drain_commands_now();
        }

        // a command that panicked drops its sender: completed (C# faulted task)
        async move {
            let _ = rx.await;
        }
    }
}

impl SharedState {
    /// The camera-lease part of C# `EnsureLoop`: while the coach holds the camera, a loop start
    /// waits for its release. True when the start was deferred. Must not be called with the
    /// guider state locked.
    pub(super) fn defer_loop_for_camera_lease(&self, token: Option<&CancellationToken>) -> bool {
        let mut g = lock(&self.inner);
        if !g.coach.camera_leased {
            return false;
        }

        g.coach.deferred_loop_start = true;
        if let Some(t) = token {
            g.coach.deferred_loop_token = Some(t.clone());
        }

        true
    }
}

// ------------------------------------------------------------------------- loop-side methods

impl GuiderInner {
    /// True while a coach measurement suspends guiding.
    pub(super) fn is_coach_measuring(&self) -> bool {
        self.coach.is_measuring()
    }

    /// Settings as set by the host plus the coach's overlay (C# `ComposeSettings`); also keeps
    /// the [`CoachLink`] mirror of the host settings current.
    pub(super) fn compose_settings(&self) -> GuiderSettings {
        lock(&self.coach.base_mirror).clone_from(&self.base_settings);
        let Some(overlay) = self.coach.overlay.clone() else {
            return self.base_settings.clone();
        };

        let base = &self.base_settings;
        match std::panic::catch_unwind(AssertUnwindSafe(|| overlay(base))) {
            Ok(s) => s,
            Err(payload) => {
                // reported from the next command (this is called with a shared borrow)
                let message = panic_message(payload.as_ref());
                if let Some(e) = self.faults.report(
                    self.clock.utc_now(),
                    "Coach.SettingsOverlay",
                    "panic",
                    &message,
                    Some(format!("panic: {message}")),
                ) {
                    lock(&self.coach.published).push_back(e);
                }

                self.base_settings.clone()
            }
        }
    }

    fn set_coach_hook_core(&mut self, hook: Option<InstalledHook>) {
        let was_measuring = self.coach.is_measuring();
        self.coach.hook = hook;
        self.coach.combined_meter.reset();
        let measuring = self.coach.is_measuring();
        let now = self.now();
        if measuring && !was_measuring {
            self.corrector.set_guiding_enabled(false, now);
            self.recenter.cancel();
            self.response.reset();
            self.runaway.reset();
        } else if !measuring && was_measuring {
            self.end_measurement(now);
        }
    }

    fn end_measurement(&mut self, now: Time) {
        self.corrector.set_guiding_enabled(true, now);
        self.corrector.backlash_mut().reset_state();
        self.runaway.reset();
        self.response.reset();
        self.tracker.distances.need_reset = true;
    }

    fn clear_coach_state_core(&mut self) {
        self.set_coach_hook_core(None);
        if self.coach.overlay.is_some() {
            self.coach.overlay = None;
            let composed = self.compose_settings();
            self.apply_settings(&composed, false);
        }
    }

    /// Called by host commands before they act: the session ends and its state is restored
    /// before the command runs (C# `InterruptCoach`; the caller holds the state, so the restore
    /// runs now, ahead of the command it posts).
    pub(super) fn interrupt_coach(&mut self, reason: CoachInterruptReason) {
        let Some(cb) = self.coach.interrupt.take() else {
            return;
        };

        self.clear_coach_state_core();
        self.safe_invoke(&cb, reason);
    }

    /// Interrupt detected on the loop (mount moved, loop ended, guiding failed).
    pub(super) fn interrupt_coach_on_loop(&mut self, reason: CoachInterruptReason) {
        let Some(cb) = self.coach.interrupt.take() else {
            return;
        };

        self.clear_coach_state_core();
        self.safe_invoke(&cb, reason);
    }

    fn safe_invoke(&mut self, cb: &CoachInterruptFn, reason: CoachInterruptReason) {
        if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| cb(reason))) {
            // the session handles its own errors
            let message = panic_message(payload.as_ref());
            self.report_fault("Coach.Interrupt", "panic", &message);
        }
    }

    pub(super) fn on_guider_failed_for_coach(&mut self, code: GuideErrorCode) {
        if self.coach.interrupt.is_none() {
            return;
        }

        if let Some(installed) = self.coach.hook.as_mut() {
            let hook = &mut installed.hook;
            let handled =
                match std::panic::catch_unwind(AssertUnwindSafe(|| hook.on_guiding_failed(code))) {
                    Ok(h) => h,
                    Err(payload) => {
                        let message = panic_message(payload.as_ref());
                        self.report_fault("Coach.OnGuidingFailed", "panic", &message);
                        false
                    }
                };

            if handled {
                // only the hook's measurement ends (e.g. a runaway during a trial); the session
                // restarts guiding
                self.set_coach_hook_core(None);
                return;
            }
        }

        self.interrupt_coach_on_loop(
            if matches!(
                code,
                GuideErrorCode::CameraFailed
                    | GuideErrorCode::CameraDisconnected
                    | GuideErrorCode::MountDisconnected
            ) {
                CoachInterruptReason::Disconnect
            } else {
                CoachInterruptReason::Stopped
            },
        );
    }

    /// The loop ended. Only a cancellation (stop capture, host token) interrupts the session
    /// here: a guiding failure was already handled by `on_guider_failed_for_coach`, and a loop
    /// that started with nothing to do ends harmlessly.
    pub(super) fn on_loop_ended_for_coach(&mut self, cancelled: bool) {
        if cancelled && !self.coach.stopping_capture {
            self.interrupt_coach_on_loop(CoachInterruptReason::Stopped);
        } else if self.coach.is_measuring() {
            self.set_coach_hook_core(None);
        }
    }

    /// Loop side of the coach mount debounce: marks frames busy and interrupts once a condition
    /// is confirmed (C# `UpdateCoachMountGate`).
    pub(super) fn on_coach_mount_snapshot(&mut self, snapshot: &MountSnapshot) {
        if self.coach.interrupt.is_none() {
            self.coach.mount_busy = false;
            self.coach.mount_gate.reset();
            return;
        }

        let now = self.clock.utc_now();
        let verdict = self
            .coach
            .mount_gate
            .update(snapshot, now, &self.settings.safety);
        self.coach.mount_busy = verdict.busy;
        if let Some(reason) = verdict.interrupt_reason {
            self.interrupt_coach_on_loop(reason);
        }
    }

    /// Publishes an event from outside the guide step: delivered by the loop (deferred behind
    /// pulses).
    pub(super) fn publish_event(&mut self, e: GuiderEvent) {
        lock(&self.coach.published).push_back(e);
    }

    pub(super) fn drain_published_events(&mut self) {
        loop {
            let next = lock(&self.coach.published).pop_front();
            match next {
                Some(e) => self.emit(e),
                None => break,
            }
        }
    }

    /// The pulses of a frame were dropped because the mount moved.
    pub(super) fn coach_pulses_dropped(&mut self) {
        self.coach.pulses_dropped = self.coach.is_measuring();
    }

    /// A new guiding session: the live hints start over (C# `ResetLiveHints`).
    pub(super) fn reset_live_hints(&mut self) {
        self.coach.live_hints.reset_session();
    }

    /// C# `BuildCoachFrame`. `combined`: measurement frames, the multi-star combined camera
    /// position from the [`CombinedPositionMeter`].
    #[allow(
        clippy::too_many_arguments,
        clippy::fn_params_excessive_bools,
        reason = "1:1 port of the C# signature"
    )]
    fn build_coach_frame(
        &self,
        frame: &GuideFrame,
        r: &MultiStarFrameResult,
        t: &MountTransform,
        mount_ofs: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
        found: bool,
        corr: Option<&GuideCorrection>,
        recenter_move: bool,
        combined: Option<GuidePoint>,
        stars_used: Option<i32>,
        pulses_dropped: bool,
    ) -> CoachFrame {
        let lock_position = self.lock_position;
        let combined_valid = combined.filter(|c| c.is_valid);
        let mount_offset = if !found {
            GuidePoint::INVALID
        } else if let Some(c) = combined_valid
            && lock_position.is_valid
        {
            t.camera_to_mount(c - lock_position)
        } else {
            mount_ofs
        };
        // the combined (multi-star) position: measured by the meter, or lock + offset of normal
        // guiding
        let mount_position = if !found {
            GuidePoint::INVALID
        } else if let Some(c) = combined_valid {
            t.camera_to_mount(c)
        } else if r.camera_offset.is_valid && lock_position.is_valid {
            t.camera_to_mount(lock_position + r.camera_offset)
        } else {
            t.camera_to_mount(r.primary.position)
        };
        let mut f = CoachFrame::new(*t);
        f.time = now;
        f.frame_number = frame.frame_number;
        f.state = self.state;
        f.mount_busy = self.coach.mount_busy;
        f.pulses_dropped = pulses_dropped;
        f.right_ascension_hours = snapshot.right_ascension_hours;
        f.star_found = found;
        f.star_position = if found {
            r.primary.position
        } else {
            GuidePoint::INVALID
        };
        f.mount_offset = mount_offset;
        f.mount_position = mount_position;
        f.snr = r.primary.snr;
        f.mass = r.primary.mass;
        f.hfd = r.primary.hfd;
        f.stars_used = stars_used.unwrap_or(r.stars_used);
        // the tracker's offset (normal guiding); the meter's combined position has another one
        f.measurement_sigma_px = if found && combined.is_none() {
            MeasurementUncertainty::frame_sigma_px(r, self.tracker.finder_options.find_mode)
        } else {
            None
        };
        f.frame_width = frame.width;
        f.frame_height = frame.height;
        f.search_region = self.tracker.search_region();
        f.pixel_scale = self.pixel_scale;
        f.exposure_ms = self.settings.exposure_ms;
        f.declination_deg = snapshot.declination_deg;
        f.max_ra_duration_ms = self.settings.max_ra_duration_ms;
        f.max_dec_duration_ms = self.settings.max_dec_duration_ms;
        f.is_settling = self.settle.is_active();
        f.is_recenter_move = recenter_move;
        f.ra_duration_ms = corr.map_or(0, |c| c.ra_duration);
        f.dec_duration_ms = corr.map_or(0, |c| c.dec_duration);
        f.dec_direction = corr.filter(|c| c.dec_duration > 0).map(|c| c.dec_direction);
        f.ra_limited = corr.is_some_and(|c| c.ra_limited);
        f.dec_limited = corr.is_some_and(|c| c.dec_limited);
        f
    }

    /// A guide frame during a coach measurement (C# `CoachMeasurementFrame`): the measurement
    /// guide step event, the frame for the hook and the pulses it requests (clamped to the max
    /// pulses).
    #[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
    pub(super) fn on_coach_measurement_frame(
        &mut self,
        frame: &GuideFrame,
        r: &MultiStarFrameResult,
        t: &MountTransform,
        mount_ofs: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
        sw: Instant,
        ra_only: bool,
    ) -> Vec<PulseCommand> {
        let mut e = GuideStepEvent::new(now);
        e.frame = frame.frame_number;
        e.time = seconds_between(now, self.guide_start);
        MOUNT_NAME.clone_into(&mut e.mount);
        e.dx = r.camera_offset.x;
        e.dy = r.camera_offset.y;
        e.ra_distance_raw = mount_ofs.x;
        e.dec_distance_raw = mount_ofs.y;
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
        e.measurement_sigma_px =
            MeasurementUncertainty::frame_sigma_px(r, self.tracker.finder_options.find_mode);
        e.stars = to_star_infos(r);
        e.timing.processing_ms = sw.elapsed().as_secs_f64() * 1000.0;
        e.coach_measurement = true;
        self.emit(GuiderEvent::GuideStep(e));

        if self.coach.hook.is_none() {
            return Vec::new();
        }

        let found = r.outcome == TrackerOutcome::Found;
        let mut combined: Option<GuidePoint> = None;
        let mut used = 1;
        if found {
            let max_stars = if self.settings.multi_star.multi_star_enabled {
                self.tracker.finder_options.max_stars
            } else {
                1
            };
            let guide_stars = self.tracker.guide_stars();
            let (p, u) = self.coach.combined_meter.measure(
                frame,
                r.primary.position,
                r.primary.snr,
                &guide_stars,
                &self.tracker.finder_options,
                self.tracker.search_region(),
                max_stars,
                self.pixel_scale,
            );
            combined = Some(p);
            used = u;
        }

        let dropped = self.coach.pulses_dropped;
        self.coach.pulses_dropped = false;
        let coach_frame = self.build_coach_frame(
            frame,
            r,
            t,
            mount_ofs,
            snapshot,
            now,
            found,
            None,
            false,
            combined,
            Some(used),
            dropped,
        );
        let Some(requested) = self.call_hook(&coach_frame) else {
            return Vec::new();
        };

        if !found || requested.is_empty() {
            return Vec::new();
        }

        // measurement pulses never exceed the configured max pulse
        requested
            .into_iter()
            .filter(|p| p.duration_ms > 0)
            .map(|mut p| {
                let max = if p.direction.axis() == GuideAxis::Ra {
                    self.settings.max_ra_duration_ms
                } else {
                    self.settings.max_dec_duration_ms
                };
                p.duration_ms = p.duration_ms.min(max);
                p
            })
            .collect()
    }

    /// A normal guide frame while an observer hook (a trial) is installed (C#
    /// `CoachObserveFrame`).
    #[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
    pub(super) fn on_coach_observe_frame(
        &mut self,
        frame: &GuideFrame,
        r: &MultiStarFrameResult,
        t: &MountTransform,
        mount_ofs: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
        corr: Option<&GuideCorrection>,
        recenter_move: bool,
    ) {
        if self
            .coach
            .hook
            .as_ref()
            .is_none_or(|h| h.hook.suspends_guiding())
        {
            return;
        }

        let coach_frame = self.build_coach_frame(
            frame,
            r,
            t,
            mount_ofs,
            snapshot,
            now,
            r.star_found(),
            corr,
            recenter_move,
            None,
            None,
            false,
        );
        let _ = self.call_hook(&coach_frame);
    }

    /// A guide frame without the star while a hook is installed (C# `CoachStarLostFrame`).
    pub(super) fn on_coach_star_lost_frame(
        &mut self,
        frame: &GuideFrame,
        r: &MultiStarFrameResult,
        t: &MountTransform,
        snapshot: &MountSnapshot,
        now: Time,
    ) {
        if self.coach.hook.is_none() {
            return;
        }

        let coach_frame = self.build_coach_frame(
            frame,
            r,
            t,
            GuidePoint::INVALID,
            snapshot,
            now,
            false,
            None,
            false,
            None,
            None,
            false,
        );
        let _ = self.call_hook(&coach_frame);
    }

    /// Hands a frame to the hook; a panicking hook is reported and interrupts the session
    /// (`None`).
    fn call_hook(&mut self, f: &CoachFrame) -> Option<Vec<PulseCommand>> {
        let installed = self.coach.hook.as_mut()?;
        let hook = &mut installed.hook;
        match std::panic::catch_unwind(AssertUnwindSafe(|| hook.on_frame(f))) {
            Ok(p) => Some(p),
            Err(payload) => {
                let message = panic_message(payload.as_ref());
                self.report_fault("Coach.OnFrame", "panic", &message);
                self.interrupt_coach_on_loop(CoachInterruptReason::Error);
                None
            }
        }
    }

    /// Live coaching hints of a normal guide step (C# `UpdateLiveHints`).
    pub(super) fn on_live_hint_step(
        &mut self,
        corr: &GuideCorrection,
        r: &MultiStarFrameResult,
        now: Time,
    ) {
        if !self.settings.live_hints
            || self.coach.interrupt.is_some()
            || self.state != GuiderState::Guiding
        {
            return;
        }

        let Some(stats) = self.last_stats.as_ref() else {
            return;
        };

        let input = LiveHintInput {
            time: now,
            stats,
            ra_limited: corr.ra_limited,
            dec_limited: corr.dec_limited,
            ra_duration_ms: corr.ra_duration,
            dec_duration_ms: corr.dec_duration,
            dec_direction: (corr.dec_duration > 0).then_some(corr.dec_direction),
            snr: r.primary.snr,
            settings: &self.settings,
        };
        let hints = self.coach.live_hints.analyse(&input);
        for hint in hints {
            self.emit(GuiderEvent::CoachHint {
                t: now,
                hint: Box::new(hint),
            });
        }
    }
}

// ---------------------------------------------------------------------- combined position meter

/// A secondary star of the [`CombinedPositionMeter`].
#[derive(Debug, Clone)]
struct Secondary {
    star: Star,
    reference: GuidePoint,
    active: bool,
}

/// Multi-star combined star position for coach measurements: the SNR-weighted mean displacement
/// of the primary and the secondary guide stars (weights SNR/primary SNR, as PHD2's multi-star
/// offset) from their positions at the start of the measurement. Unlike the guide loop's
/// refinement it has no stabilisation or excursion gates, so it stays consistent during unguided
/// drift and test pulses; the seeing it measures has the same multi-star averaging as the guided
/// RMS. A secondary whose displacement departs from the primary's by more than max(2 px, 3″) is
/// dropped (hot pixel, wrong star). C# internal.
#[derive(Debug, Clone)]
pub struct CombinedPositionMeter {
    secondaries: Vec<Secondary>,
    primary_reference: GuidePoint,
}

impl Default for CombinedPositionMeter {
    fn default() -> Self {
        Self {
            secondaries: Vec::new(),
            primary_reference: GuidePoint::INVALID,
        }
    }
}

impl CombinedPositionMeter {
    /// Starts over (a new measurement).
    pub fn reset(&mut self) {
        self.secondaries.clear();
        self.primary_reference = GuidePoint::INVALID;
    }

    /// Combined camera position this frame (the primary's reference plus the weighted mean
    /// displacement) and the number of stars used.
    #[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
    pub fn measure(
        &mut self,
        frame: &GuideFrame,
        primary: GuidePoint,
        primary_snr: f64,
        guide_stars: &[&GuideStar],
        finder: &StarFinderOptions,
        search_region: i32,
        max_stars: i32,
        pixel_scale: f64,
    ) -> (GuidePoint, i32) {
        let mut used = 1;
        if !self.primary_reference.is_valid {
            self.primary_reference = primary;
            let max_secondaries = usize::try_from(max_stars - 1).unwrap_or(0);
            let mut i = 1;
            while i < guide_stars.len() && self.secondaries.len() < max_secondaries {
                let mut s = Star::new();
                s.position = guide_stars[i].position;
                if guide_stars[i].position.is_valid
                    && s.find_at_position(
                        frame,
                        search_region,
                        finder.find_mode,
                        finder.min_hfd,
                        finder.max_hfd,
                        finder.saturation_adu,
                    )
                {
                    let reference = s.position;
                    self.secondaries.push(Secondary {
                        star: s,
                        reference,
                        active: true,
                    });
                }

                i += 1;
            }

            used += i32::try_from(self.secondaries.len()).unwrap_or(i32::MAX);
            return (primary, used);
        }

        let px = primary.x - self.primary_reference.x;
        let py = primary.y - self.primary_reference.y;
        let (mut sum_x, mut sum_y, mut sum_w) = (px, py, 1.0);
        let limit = 2.0_f64.max(3.0 / if pixel_scale > 0.0 { pixel_scale } else { 1.0 });
        for sec in &mut self.secondaries {
            if !sec.active
                || !sec.star.find_at_position(
                    frame,
                    search_region,
                    finder.find_mode,
                    finder.min_hfd,
                    finder.max_hfd,
                    finder.saturation_adu,
                )
            {
                continue;
            }

            let dx = sec.star.x() - sec.reference.x;
            let dy = sec.star.y() - sec.reference.y;
            if ((dx - px) * (dx - px) + (dy - py) * (dy - py)).sqrt() > limit {
                sec.active = false;
                continue;
            }

            let w = if primary_snr > 0.0 {
                sec.star.snr / primary_snr
            } else {
                1.0
            };
            sum_x += w * dx;
            sum_y += w * dy;
            sum_w += w;
            used += 1;
        }

        (
            GuidePoint::new(
                self.primary_reference.x + sum_x / sum_w,
                self.primary_reference.y + sum_y / sum_w,
            ),
            used,
        )
    }
}

// --------------------------------------------------------------------------- coach mount gate

/// Verdict of the [`CoachMountGate`] (C# `CoachMountVerdict`, internal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoachMountVerdict {
    /// A mount condition (slewing, homing, tracking off, ...) is active: measurements skip the
    /// frame.
    pub busy: bool,
    /// Set when the condition interrupts the coach session.
    pub interrupt_reason: Option<CoachInterruptReason>,
}

/// Debounces mount-state reports for Guiding Coach sessions (shared by the guide loop and the
/// camera check). Disconnected and Parked interrupt at once. Slewing, Homing and `TrackingOff`
/// interrupt only when they persist for [`SafetySettings::coach_mount_interrupt_seconds`], or
/// at once when the pointing moved more than [`SafetySettings::large_move_arcmin`] since the
/// condition started (a real goto); until then the frames are only marked busy. Some INDI
/// drivers report "slewing" for a few seconds after guide pulses, which must not cancel a
/// session. Normal guiding is not affected (it still pauses at once). C# internal; here it lives
/// in the guider state (one lock) instead of carrying its own.
#[derive(Debug, Clone, Default)]
pub struct CoachMountGate {
    since: Option<Time>,
    start: Option<MountSnapshot>,
}

impl CoachMountGate {
    /// Forgets the active condition.
    pub fn reset(&mut self) {
        self.since = None;
        self.start = None;
    }

    /// Judges a mount snapshot.
    pub fn update(
        &mut self,
        m: &MountSnapshot,
        now: Time,
        settings: &SafetySettings,
    ) -> CoachMountVerdict {
        let reason = MountStateWatcher::evaluate(m);
        if reason == MountPauseReason::None {
            // a goto that finished between two checks: the pointing moved far while the
            // condition was active
            let moved_far = self.start.as_ref().is_some_and(|s| {
                MountStateWatcher::moved_far_limit(s, m, settings.large_move_arcmin)
            });
            self.since = None;
            self.start = None;
            return CoachMountVerdict {
                busy: false,
                interrupt_reason: moved_far.then_some(CoachInterruptReason::Slew),
            };
        }

        if reason == MountPauseReason::Disconnected {
            return CoachMountVerdict {
                busy: true,
                interrupt_reason: Some(CoachInterruptReason::Disconnect),
            };
        }

        if reason == MountPauseReason::Parked {
            return CoachMountVerdict {
                busy: true,
                interrupt_reason: Some(CoachInterruptReason::Slew),
            };
        }

        let since = *self.since.get_or_insert(now);
        let start = self.start.get_or_insert(*m);
        if MountStateWatcher::moved_far_limit(start, m, settings.large_move_arcmin) {
            return CoachMountVerdict {
                busy: true,
                interrupt_reason: Some(CoachInterruptReason::Slew),
            };
        }

        if seconds_between(now, since) >= settings.coach_mount_interrupt_seconds {
            return CoachMountVerdict {
                busy: true,
                interrupt_reason: Some(if reason == MountPauseReason::TrackingOff {
                    CoachInterruptReason::TrackingOff
                } else {
                    CoachInterruptReason::Slew
                }),
            };
        }

        CoachMountVerdict {
            busy: true,
            interrupt_reason: None,
        }
    }
}
